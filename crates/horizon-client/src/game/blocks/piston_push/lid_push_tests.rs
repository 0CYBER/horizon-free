use super::Lid;
use super::h255_mob_piston_ground_tests::with_game;
use crate::game::Game;
use horizon_client::mobs::{MobEvent, Species};
use horizon_core::geometry::{Aabb, Vec3};

/// The fall is clipped against the blue ice before the horizontal step
/// puts the entire box over air. The landing surface still supplies drag.
#[test]
#[ignore = "daily"]
fn item_and_orb_keep_the_landing_surface_for_friction() {
    with_game(|game| {
        assert!(game.run_command("fill 9 199 4 10 199 4 air"));
        assert!(game.run_command("setblock 11 199 4 blue_ice"));
        assert!(
            game.run_command(r#"summon item 10.96 200 4.5 {Item:{id:"minecraft:stone",count:1}}"#)
        );
        let motion = Vec3::new(-0.75, 0.0, 0.0);
        let mut item = game.dropped[0].clone();
        let mut orb = horizon_client::entities::ExperienceOrb::new(1, item.position, motion, 1);
        item.velocity = motion;
        let step = item.tick_move(
            &game.world,
            game.res.facts(),
            game.collision,
            false,
            (0.0, 0.0),
            &[],
            None,
            None,
            &game.loop_context,
        );
        item.tick_settle(
            &game.world,
            game.res.facts(),
            false,
            step,
            Some(game.world_movement()),
            &game.loop_context,
        );
        orb.tick_among(
            &game.world,
            game.res.facts(),
            game.collision,
            None,
            true,
            &mut || 0.0,
            None,
            &game.motion.fluids,
            &game.loop_context,
            &mut |_, _| {},
            &[],
        );
        let expected = motion.x * f64::from(0.98_f32 * 0.989_f32);
        assert_eq!(item.velocity.x, expected);
        assert_eq!(orb.velocity.x, expected);
    });
}

#[test]
#[ignore = "daily"]
fn pushed_bodies_keep_the_landing_block_until_the_next_move() {
    use crate::game::entity::{Entity as _, with_entity};
    with_game(|game| {
        assert!(game.run_command("fill 9 199 4 10 199 22 air"));
        assert!(game.run_command("fill 11 199 4 11 199 22 blue_ice"));
        let kinds = [
            "item",
            "experience_orb",
            "oak_boat",
            "minecart",
            "arrow",
            "firework_rocket",
            "tnt",
            "falling_block",
            "trident",
        ];
        for (i, kind) in kinds.iter().enumerate() {
            let z = 4.5 + 2.0 * i as f64;
            let at = [10.96, 200.0, z];
            match *kind {
                "trident" => {
                    let id = game.take_entity_id();
                    game.tridents
                        .push(crate::game::trident::ThrownTrident::remote(
                            id,
                            Vec3::new(at[0], at[1], z),
                            10.0,
                            0.0,
                        ));
                }
                "falling_block" => assert!(game.run_command(&format!(
                    r#"summon falling_block 10.96 200 {z} {{BlockState:"minecraft:gravel",Time:1}}"#
                ))),
                "experience_orb" => {
                    assert!(game.run_command(&format!("summon experience_orb 10.96 200 {z}")))
                }
                _ => {
                    let data = if *kind == "item" {
                        r#"{Item:{id:"minecraft:stone",count:1}}"#
                    } else {
                        "{}"
                    };
                    game.summon_with_nbt(&format!("minecraft:{kind}"), at, data)
                        .unwrap();
                }
            }
        }
        // The body centres are in column 10, but only the edge of the
        // box in column 11 is supported. Exercise the public ground reads.
        let mut output = std::env::var_os("HORIZON_BODY_SUPPORT_OUTPUT")
            .map(|path| std::fs::File::create(path).unwrap());
        let mut check = |game: &Game<'_>, stage: &str, grounded, x, y| {
            let mut samples = [None; 9];
            for handle in game.entity_handles() {
                let (id, p) = with_entity!(game, handle, e => (e.id(), e.position()));
                let i = ((p.z - 4.5) / 2.0) as usize;
                let name = kinds[i];
                let e = game.entity(id).unwrap();
                let on = [x, y, p.z.floor() as i32];
                let ground = game.entity_on_ground(e).unwrap();
                let block = game.entity_on_block(e).unwrap();
                assert_eq!(ground, grounded, "{stage}: {name}");
                assert_eq!(block, on, "{stage}: {name}");
                samples[i] = Some((ground, block));
            }
            for sample in samples {
                let (ground, [x, y, z]) = sample.expect("body present");
                if let Some(file) = output.as_mut() {
                    use std::io::Write;
                    writeln!(file, "{stage} {ground} {x} {y} {z}").unwrap();
                }
            }
        };
        let swept = area(9.0, 4.0, 12.0, 22.0);
        game.lid_push(Lid::Box, swept, Vec3::new(0.0, -0.1, 0.0));
        check(game, "land", true, 11, 199);
        // Three ItemEntity.tick rounds skip move. A fresh lookup would
        // prefer the new gold immediately; the other bodies stay idle.
        assert!(game.run_command("fill 10 199 4 10 199 22 gold_block"));
        game.ticked_entities_through = game.next_entity;
        let item = game.dropped.iter_mut().next().unwrap();
        item.ticks = 4 - item.id % 4;
        item.velocity = Vec3::ZERO;
        for _ in 0..3 {
            game.tick_items();
            check(game, "idle", true, 11, 199);
        }
        game.tick_items();
        let item = game.entity(game.dropped[0].id).unwrap();
        assert_eq!(game.entity_on_block(item), Some([10, 199, 4]));
        // An actual zero move on the authoritative side clears support.
        game.lid_push(Lid::Box, swept, Vec3::ZERO);
        check(game, "zero", false, 10, 199);
        assert!(game.run_command("fill 10 199 4 10 199 22 air"));
        // The end footprint is over air. The fall was still stopped by ice.
        game.lid_push(Lid::Box, swept, Vec3::new(-0.75, -0.1, 0.0));
        check(game, "edge", true, 11, 199);
        game.lid_push(Lid::Box, swept, Vec3::new(0.0, 0.25, 0.0));
        check(game, "up", false, 10, 200);
    });
}

/// A shulker standing out of the way, whose lid pushes in the tests.
fn shulker(game: &mut Game<'_>) -> u32 {
    assert!(game.run_command("summon minecraft:shulker 24 200 24 {NoAI:1b}"));
    game.mobs
        .iter()
        .find(|m| m.species() == Species::Shulker)
        .expect("the shulker")
        .id
}

/// The box a lid swept, from (x0, 200, z0) to (x1, 201, z1).
fn area(x0: f64, z0: f64, x1: f64, z1: f64) -> Aabb {
    Aabb::new(Vec3::new(x0, 200.0, z0), Vec3::new(x1, 201.0, z1))
}

fn item_y(game: &Game<'_>) -> f64 {
    game.dropped.iter().next().expect("the item").position.y
}

fn arrow_y(game: &Game<'_>) -> f64 {
    let arrow = game
        .creatures
        .projectiles
        .iter()
        .find(|p| p.arrow.is_some());
    arrow.expect("the arrow").position.y
}

/// `Shulker.onPeekAmountChange` moves every entity it meets with
/// `Entity.move(MoverType.SHULKER, …)`, so a dropped item, a boat and an
/// arrow rise with the lid as a mob does: each by the whole 0.25 up, as
/// nothing is above them.
#[test]
#[ignore = "daily"]
fn a_shulker_lid_pushes_an_item_a_boat_and_a_projectile() {
    with_game(|game| {
        let shulker = shulker(game);
        assert!(game.run_command(
            "summon minecraft:item 10.5 200 10.5 {Item:{id:\"minecraft:stone\",count:1}}"
        ));
        assert!(game.run_command("summon minecraft:oak_boat 13.5 200 10.5"));
        assert!(game.run_command("summon minecraft:arrow 16.5 200 10.5 {NoGravity:1b}"));
        game.handle_mob_events(vec![MobEvent::LidPush {
            shulker,
            area: area(9.0, 9.0, 18.0, 12.0),
            delta: [0.0, 0.25, 0.0],
        }])
        .unwrap();
        assert_eq!(item_y(game), 200.25, "the item rises with the lid");
        assert_eq!(
            game.boats[0].position.y, 200.25,
            "the boat rises with the lid"
        );
        assert_eq!(arrow_y(game), 200.25, "the arrow rises with the lid");
    });
}

/// `Entity.move` collides the push with the blocks: a stone a block above
/// the floor stops a rising item at its 0.25 high box (201 - 0.25), a pig
/// at its 0.9 high one and the player at its 1.8 high one, two blocks up,
/// short of the whole 1.0 or 0.5 the lid asked for.
#[test]
#[ignore = "daily"]
fn a_wall_stops_what_a_shulker_lid_pushes() {
    with_game(|game| {
        let shulker = shulker(game);
        assert!(game.run_command("setblock 10 201 10 minecraft:stone"));
        assert!(game.run_command("setblock 13 201 13 minecraft:stone"));
        assert!(game.run_command("setblock 2 202 2 minecraft:stone"));
        assert!(game.run_command(
            "summon minecraft:item 10.5 200 10.5 {Item:{id:\"minecraft:stone\",count:1}}"
        ));
        assert!(game.run_command("summon minecraft:pig 13.5 200 13.5 {NoAI:1b}"));
        let lid = Lid::Shulker(shulker);
        game.lid_push(lid, area(10.0, 10.0, 11.0, 11.0), Vec3::new(0.0, 1.0, 0.0));
        game.lid_push(lid, area(13.0, 13.0, 14.0, 14.0), Vec3::new(0.0, 0.5, 0.0));
        game.lid_push(lid, area(2.0, 2.0, 3.0, 3.0), Vec3::new(0.0, 0.5, 0.0));
        assert_eq!(item_y(game), 200.75, "the stone stops the item");
        let pig = game.mobs.iter().find(|m| m.species() == Species::Pig);
        let pig = pig.expect("the pig").position.y;
        let pig_height = f64::from(0.9_f32);
        assert!(
            (pig - (201.0 - pig_height)).abs() < 1.0e-9,
            "the stone stops the pig: {pig}"
        );
        let player = game.player.as_ref().unwrap().position.y;
        let player_height = f64::from(1.8_f32);
        assert!(
            (player - (202.0 - player_height)).abs() < 1.0e-9,
            "the stone stops the player: {player}"
        );
    });
}

fn dropped(game: &Game<'_>, item: &str) -> usize {
    game.dropped
        .iter()
        .filter(|d| &*d.stack.item == item)
        .count()
}

/// `BlockAttachedEntity.move`: a lid that moves a painting, an item frame
/// or a cushion breaks it on the server (`kill`, then `dropItem(level,
/// null)`): the painting drops a painting, the frame an item frame and
/// the stick it held (drop chance 1), the white cushion a white cushion.
/// `ItemFrame.move` leaves a fixed frame where it is, its stick in it.
#[test]
#[ignore = "daily"]
fn a_shulker_lid_breaks_the_hanging_entities_it_meets() {
    with_game(|game| {
        let shulker = shulker(game);
        assert!(game.run_command(
            "summon minecraft:painting 10.5 200.5 10.5 {block_pos:[I;10,200,10],facing:2b,variant:\"minecraft:kebab\"}"
        ));
        assert!(game.run_command(
            "summon minecraft:item_frame 13.5 200.5 10.5 {Facing:2b,Item:{id:\"minecraft:stick\",count:1}}"
        ));
        assert!(game.run_command(
            "summon minecraft:item_frame 16.5 200.5 10.5 {Facing:2b,Fixed:1b,Item:{id:\"minecraft:stick\",count:1}}"
        ));
        assert!(game.run_command("summon minecraft:cushion 19.5 200 10.5"));
        assert_eq!(game.paintings.len(), 1);
        assert_eq!(game.item_frames.len(), 2);
        assert_eq!(game.cushions.len(), 1);
        game.handle_mob_events(vec![MobEvent::LidPush {
            shulker,
            area: area(9.0, 9.0, 21.0, 12.0),
            delta: [0.0, 0.25, 0.0],
        }])
        .unwrap();
        assert!(game.paintings.is_empty(), "the painting broke");
        assert_eq!(dropped(game, "minecraft:painting"), 1);
        assert_eq!(game.item_frames.len(), 1, "the loose frame broke");
        assert!(game.item_frames[0].fixed, "the fixed frame stays");
        assert!(game.item_frames[0].item.is_some(), "with its stick");
        assert_eq!(dropped(game, "minecraft:item_frame"), 1);
        assert_eq!(dropped(game, "minecraft:stick"), 1);
        assert!(game.cushions.is_empty(), "the cushion broke");
        assert_eq!(dropped(game, "minecraft:white_cushion"), 1);
    });
}

/// `isPassengerOfSameVehicle`: a shulker riding a boat leaves the boat
/// and the player riding it where they are, on the server's walk and on a
/// client's own player. Once the shulker rides nothing, the same lid
/// lifts the client's player the whole 0.25.
#[test]
#[ignore = "daily"]
fn a_shulker_lid_spares_what_shares_its_vehicle() {
    with_game(|game| {
        let shulker = shulker(game);
        assert!(game.run_command("summon minecraft:oak_boat 2.5 200 6.5"));
        let boat = game.boats[0].id;
        let i = game.mobs.iter().position(|m| m.id == shulker).unwrap();
        game.mobs[i].extra.mount = Some(boat);
        game.riding = Some(boat);
        let (around, lift) = (area(1.0, 1.0, 4.0, 8.0), Vec3::new(0.0, 0.25, 0.0));
        game.lid_push(Lid::Shulker(shulker), around, lift);
        assert_eq!(
            game.boats[0].position.y, 200.0,
            "the shulker's vehicle stays"
        );
        let player_y = |game: &Game<'_>| game.player.as_ref().unwrap().position.y;
        assert_eq!(player_y(game), 200.0, "its fellow passenger stays");
        game.lid_push_local(Lid::Shulker(shulker), around, lift);
        assert_eq!(player_y(game), 200.0, "a client's own player stays too");
        game.mobs[i].extra.mount = None;
        game.lid_push_local(Lid::Shulker(shulker), around, lift);
        assert_eq!(player_y(game), 200.25, "nothing shared: the lid lifts it");
    });
}

/// `Shulker.onPeekAmountChange` leaves out the entities with `noPhysics`
/// (a NoGravity armor stand, a shulker bullet) and the other shulkers;
/// a shulker box's lid has no such rule, and its `Entity.move` moves the
/// stand the whole way (`noPhysics`: `setPos`).
#[test]
#[ignore = "daily"]
fn a_shulker_lid_leaves_no_physics_bodies_and_shulkers_be() {
    with_game(|game| {
        let shulker = shulker(game);
        assert!(game.run_command("summon minecraft:armor_stand 10.5 200 10.5 {NoGravity:1b}"));
        assert!(game.run_command("summon minecraft:shulker_bullet 13.5 200 10.5"));
        assert!(game.run_command("summon minecraft:shulker 16 200 10 {NoAI:1b}"));
        let lid = area(9.0, 9.0, 18.0, 12.0);
        let lift = Vec3::new(0.0, 0.25, 0.0);
        game.lid_push(Lid::Shulker(shulker), lid, lift);
        assert_eq!(
            game.armor_stands[0].position.y, 200.0,
            "the stand has no physics"
        );
        let bullet = game
            .creatures
            .projectiles
            .iter()
            .next()
            .expect("the bullet");
        assert_eq!(bullet.position.y, 200.0, "the bullet has no physics");
        let other = game
            .mobs
            .iter()
            .find(|m| m.id != shulker)
            .expect("the other shulker");
        assert_eq!(other.position.y, 200.0, "a shulker is not pushed");
        game.lid_push(Lid::Box, lid, lift);
        assert_eq!(
            game.armor_stands[0].position.y, 200.25,
            "a box's lid moves the stand"
        );
    });
}

/// A general entity row with `PushReaction::IgnoreEntity` is skipped by a
/// piston and by a shulker box's lid (`Lid::Box`), while a shulker mob's
/// lid (`Lid::Shulker`) uses its own exclusions (`lid_spares`) and still
/// moves it.
#[test]
#[ignore = "daily"]
fn general_row_ignore_entity_skips_piston_and_box_but_shulker_lid_moves_it() {
    use super::super::general::{
        GeneralEntityRecord, GeneralTypeEnvelope, with_test_general_catalog,
    };
    use horizon_core::geometry::Direction;
    use horizon_core::position::BlockPos;
    use horizon_world::level::pistons::MovingPiston;
    let ignored_decl = mod_api::__private::GeneralEntityTypeDeclaration {
        mod_id: "testmod".into(),
        id: "testmod:anchored".into(),
        push_reaction: mod_api::PushReaction::IgnoreEntity,
        ..Default::default()
    };
    with_test_general_catalog(&[ignored_decl], || {
        with_game(|game| {
            let shulker = shulker(game);
            let record = GeneralEntityRecord {
                position: [10.5, 200.0, 10.5],
                velocity: [0.0; 3],
                rotation: [0.0, 0.0],
                on_ground: false,
                uuid: [9, 8, 7, 6],
                base: Default::default(),
                custom_name: None,
                custom_name_visible: false,
                envelope: GeneralTypeEnvelope {
                    type_key: "testmod:anchored".into(),
                    payload_version: 1,
                    payload_bytes: Vec::new(),
                },
                passengers: Vec::new(),
            };
            game.load_general_tree(record.to_tag(), &mut None).unwrap();
            let before = game.resident_entities.general.rows[0].position;

            // Moving piston: ignored because push reaction is IgnoreEntity.
            let piston_pos = BlockPos::new(10, 200, 10);
            let piston = MovingPiston {
                moved_state: game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap(),
                direction: Direction::East,
                extending: true,
                source: false,
                progress: 0.0,
                progress_o: 0.0,
                last_ticked: 0,
                death_ticks: 0,
                id: 1,
            };
            game.push_piston_entities(vec![(piston_pos, piston, 0.5)]);
            assert_eq!(
                game.resident_entities.general.rows[0].position, before,
                "a piston ignores a general row with IgnoreEntity"
            );

            // Shulker box lid: ignored because push reaction is IgnoreEntity.
            let lid = area(9.0, 9.0, 12.0, 12.0);
            let lift = Vec3::new(0.0, 0.25, 0.0);
            game.lid_push(Lid::Box, lid, lift);
            assert_eq!(
                game.resident_entities.general.rows[0].position, before,
                "a shulker box ignores a general row with IgnoreEntity"
            );

            // Shulker mob lid: moves the row because shulker lids do not check piston reaction.
            game.lid_push(Lid::Shulker(shulker), lid, lift);
            assert_eq!(
                game.resident_entities.general.rows[0].position.y,
                before.y + 0.25,
                "a shulker mob's lid moves a general row with IgnoreEntity"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn piston_and_lid_push_update_collision_flags_for_mob_guest_and_player() {
    use crate::game::{
        entity::EntityHandle, move_gate::MoveWho, native_guest_turn_tests::with_guests,
    };
    use horizon_client::chunk::Chunk;
    use horizon_core::geometry::Direction;
    use std::sync::Arc;

    with_guests(|game| {
        if !game.world.chunks.contains_key(&(0, 0)) {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        }
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in 1..=9 {
            for z in 1..=7 {
                game.world.set(x, 199, z, stone).unwrap();
            }
        }
        for y in 200..=202 {
            game.world.set(6, y, 4, stone).unwrap();
        }
        game.world.set(4, 202, 4, stone).unwrap();

        // 1. Mob via `move_pushed` and `move_by_lid`.
        let kind = game.res.mob_types().get("minecraft:husk").unwrap().clone();
        let mut husk = horizon_client::mobs::Mob::new(40, kind, Vec3::new(5.5, 200.0, 4.5), 0.0);
        husk.no_ai = true;
        husk.no_gravity = true;
        game.mobs.push(husk);
        let mob_idx = 0;
        let mob_handle = MoveWho::Entity(EntityHandle::Mob(mob_idx));
        let push_mob = |game: &mut Game<'_>, pos: Vec3, delta: Vec3, dir: Direction| {
            game.mobs[mob_idx].position = pos;
            let m = &game.mobs[mob_idx];
            game.move_pushed(
                mob_handle,
                m.bounds(),
                [m.position.x, m.position.z],
                m.max_up_step(&game.motion.attributes),
                m.on_ground,
                delta,
                dir,
                &mut Vec::new(),
            );
        };

        // Horizontal piston push into stone wall at x = 6.
        game.world.game_time = 10;
        push_mob(
            game,
            Vec3::new(5.5, 200.0, 4.5),
            Vec3::new(0.4, 0.0, 0.0),
            Direction::East,
        );
        assert!(game.mobs[mob_idx].horizontal_collision);
        assert!(!game.mobs[mob_idx].vertical_collision);
        assert!(!game.mobs[mob_idx].vertical_collision_below);

        // Downward piston push onto floor at y = 200.
        game.world.game_time = 11;
        push_mob(
            game,
            Vec3::new(4.5, 200.1, 4.5),
            Vec3::new(0.0, -0.4, 0.0),
            Direction::Down,
        );
        assert!(!game.mobs[mob_idx].horizontal_collision);
        assert!(game.mobs[mob_idx].vertical_collision);
        assert!(game.mobs[mob_idx].vertical_collision_below);
        assert!(game.mobs[mob_idx].on_ground);

        // Upward lid push into ceiling at y = 202.
        game.mobs[mob_idx].position = Vec3::new(4.5, 200.0, 4.5);
        let area = Aabb::new(Vec3::new(4.0, 200.0, 4.0), Vec3::new(5.0, 201.0, 5.0));
        game.lid_push(Lid::Box, area, Vec3::new(0.0, 0.4, 0.0));
        assert!(!game.mobs[mob_idx].horizontal_collision);
        assert!(game.mobs[mob_idx].vertical_collision);
        assert!(!game.mobs[mob_idx].vertical_collision_below);
        assert!(!game.mobs[mob_idx].on_ground);

        // `no_physics` clears all three flags in both `move_by_lid` and `move_pushed`.
        game.mobs[mob_idx].no_physics = true;
        game.mobs[mob_idx].horizontal_collision = true;
        game.mobs[mob_idx].vertical_collision = true;
        game.mobs[mob_idx].vertical_collision_below = true;
        game.lid_push(Lid::Box, area, Vec3::new(0.0, 0.25, 0.0));
        assert!(!game.mobs[mob_idx].horizontal_collision);
        assert!(!game.mobs[mob_idx].vertical_collision);
        assert!(!game.mobs[mob_idx].vertical_collision_below);

        game.world.game_time = 12;
        game.mobs[mob_idx].horizontal_collision = true;
        game.mobs[mob_idx].vertical_collision = true;
        game.mobs[mob_idx].vertical_collision_below = true;
        push_mob(
            game,
            Vec3::new(5.5, 200.0, 4.5),
            Vec3::new(0.4, 0.0, 0.0),
            Direction::East,
        );
        assert!(!game.mobs[mob_idx].horizontal_collision);
        assert!(!game.mobs[mob_idx].vertical_collision);
        assert!(!game.mobs[mob_idx].vertical_collision_below);

        // 2. Guest via `move_pushed` and `lid_push`.
        let conn = 13u32;
        let place_guest = |game: &mut Game<'_>, pos: [f64; 3], on_ground: bool| {
            game.lan.as_mut().unwrap().hub.update_guest(conn, |g| {
                g.position = pos;
                g.first_good = pos;
                g.on_ground = on_ground;
                g.loaded = true;
                g.load_timeout = 0;
                g.game_mode = 0;
            });
        };

        // Downward piston push onto floor sets vertical_collision + vertical_collision_below + on_ground.
        game.world.game_time = 13;
        place_guest(game, [4.5, 200.1, 4.5], false);
        let steps = game.push_step_heights();
        let body = game
            .push_body(MoveWho::Guest(conn), None, &steps, true)
            .unwrap();
        game.move_pushed(
            MoveWho::Guest(conn),
            body.bounds,
            [body.position.x, body.position.z],
            body.step_height,
            body.on_ground,
            Vec3::new(0.0, -0.4, 0.0),
            Direction::Down,
            &mut Vec::new(),
        );
        let g = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
        assert!(!g.horizontal_collision);
        assert!(g.vertical_collision);
        assert!(g.vertical_collision_below);
        assert!(g.on_ground);

        // Horizontal piston push into wall sets horizontal_collision and preserves vertical_collision*.
        game.world.game_time = 14;
        place_guest(game, [5.5, 200.0, 4.5], true);
        let steps = game.push_step_heights();
        let body = game
            .push_body(MoveWho::Guest(conn), None, &steps, true)
            .unwrap();
        game.move_pushed(
            MoveWho::Guest(conn),
            body.bounds,
            [body.position.x, body.position.z],
            body.step_height,
            body.on_ground,
            Vec3::new(0.4, 0.0, 0.0),
            Direction::East,
            &mut Vec::new(),
        );
        let g = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
        assert!(g.horizontal_collision);
        assert!(g.vertical_collision);
        assert!(g.vertical_collision_below);
        assert!(g.on_ground);

        // Upward lid push into ceiling sets vertical_collision without vertical_collision_below.
        place_guest(game, [4.5, 200.0, 4.5], true);
        game.lid_push(Lid::Box, area, Vec3::new(0.0, 0.5, 0.0));
        let g = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
        assert!(!g.horizontal_collision);
        assert!(g.vertical_collision);
        assert!(!g.vertical_collision_below);
        assert!(!g.on_ground);

        // 3. Local `Player` via `move_pushed`.
        if game.player.is_none() {
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(5.5, 200.0, 4.5))
                    .unwrap(),
            );
        }
        let player = game.player.as_mut().unwrap();
        player.position = Vec3::new(5.5, 200.0, 4.5);
        player.ground.on_ground = true;
        player.collision = Default::default();
        game.world.game_time = 15;
        let steps = game.push_step_heights();
        let body = game.push_body(MoveWho::Player, None, &steps, true).unwrap();
        game.move_pushed(
            MoveWho::Player,
            body.bounds,
            [body.position.x, body.position.z],
            body.step_height,
            body.on_ground,
            Vec3::new(0.4, 0.0, 0.0),
            Direction::East,
            &mut Vec::new(),
        );
        let player = game.player.as_ref().unwrap();
        assert!(player.collision.horizontal);
        assert!(!player.collision.vertical);
        assert!(!player.collision.below);
    });
}
