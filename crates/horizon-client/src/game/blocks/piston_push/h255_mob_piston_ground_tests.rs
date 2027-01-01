use super::*;
use crate::game::{Audio, Options, Progress, Settings, load_resources};
use horizon_client::{chunk::Chunk, motion::PlayerMotion};
use horizon_core::{position::ChunkPos, random::RandomSource};
use std::sync::Arc;
pub(super) fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    with_role_game(
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        test,
    );
}
fn with_role_game(
    role: crate::game::execution_role::ExecutionRole,
    test: impl FnOnce(&mut Game<'_>),
) {
    mod_platform::testing::with_mods(Default::default(), || {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.game_dir = Some(
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
                .join(format!("h255-{:?}", std::thread::current().id())),
        );
        options.execution_role = role;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.native_lifecycle
            .begin_open(mod_api::Authority::IntegratedServer);
        game.build_registries();
        game.set_allow_commands(true);

        let mut center = Chunk::empty(0, 0);
        center.lit = true;
        game.world.chunks.insert((0, 0), Arc::new(center));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("difficulty normal"));
        assert!(game.run_command("forceload add 0 0"));
        for x in -1..=1 {
            for z in -1..=1 {
                if x == 0 && z == 0 {
                    continue;
                }
                let mut chunk = Chunk::empty(x, z);
                chunk.lit = true;
                game.world.chunks.insert((x, z), Arc::new(chunk));
                game.block_ticks
                    .add_empty_chunk(ChunkPos::new(x, z))
                    .unwrap();
            }
        }
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5)).unwrap());
        game.load_ticking_neighbourhood(0, 0);
        game.creative = true;
        assert!(game.run_command("fill 0 199 0 31 199 31 stone"));
        game.world.random.set_seed(255);
        game.update_chunk_tickets();
        assert!(crate::game::ticking_chunk(&game.world, 0, 0));
        assert!(game.tickets.levels().block_ticking(0, 0));
        test(&mut game);
    });
}
fn mob_index(game: &Game<'_>, n: i32) -> usize {
    let id = game
        .persist
        .uuids
        .iter()
        .find_map(|(id, u)| (*u == [255, 1, 0, n]).then_some(*id))
        .unwrap();
    game.mobs.iter().position(|m| m.id == id).unwrap()
}
/// `ServerLevel.tickPassenger`: the pig was pushed west out of its lazy
/// cart's chunk into a ticking one (#18069). Vanilla neither reseats it
/// (`positionRider` runs in the cart's tick, which does not run) nor
/// ticks it on its own, and the riding link survives until the cart's
/// chunk ticks again.
#[test]
#[ignore = "daily"]
fn displaced_pig_stays_linked_to_a_lazy_minecart() {
    with_game(|game| {
        game.player = None;
        game.load_ticking_neighbourhood(1, 0);
        game.update_chunk_tickets();
        assert!(game.entity_ticking_area()(15, 4));
        assert!(!game.entity_ticking_area()(16, 4));
        assert!(game.tickets.levels().block_ticking(1, 0));

        assert!(game.run_command(
            r#"summon minecart 16.5 200 4.5 {Passengers:[{id:"minecraft:pig",UUID:[I;255,1,0,3],NoAI:1b}]}"#
        ));
        let pig = mob_index(game, 3);
        let cart = game.carts[0].id;
        assert_eq!(game.mobs[pig].extra.mount, Some(cart));

        // The pig has just been pushed across the boundary by a piston.
        let displaced = Vec3::new(15.5, 200.1875, 4.5);
        let velocity = Vec3::new(-1.0, 0.0, 0.0);
        game.mobs[pig].position = displaced;
        game.mobs[pig].velocity = velocity;
        let age = game.mobs[pig].age;
        game.tick_creature_entities().unwrap();
        let pig = mob_index(game, 3);
        assert_eq!(
            game.mobs[pig].age, age,
            "the lazy cart's passenger does not tick"
        );
        assert_eq!(game.mobs[pig].position, displaced);
        assert_eq!(game.mobs[pig].velocity, velocity);
        assert_eq!(game.mobs[pig].extra.mount, Some(cart));

        // Once the cart's chunk entity-ticks again, it seats the pig.
        assert!(game.run_command("forceload add 16 0"));
        game.update_chunk_tickets();
        assert!(game.entity_ticking_area()(16, 4));
        game.sync_riders();
        let pig = mob_index(game, 3);
        assert_eq!(game.mobs[pig].position.x, 16.5);
        assert_eq!(game.mobs[pig].velocity, Vec3::ZERO);
        assert_eq!(game.mobs[pig].extra.mount, Some(cart));

        // A cart moving under its own tick can seat its rider on the
        // lazy side on the way out, before both stop ticking.
        assert!(game.run_command("forceload remove 16 0"));
        game.update_chunk_tickets();
        game.carts.update(0, |cart| {
            cart.position = Vec3::new(15.9, 200.0, 4.5);
            cart.velocity = Vec3::new(0.4, 0.0, 0.0);
        });
        let pig = mob_index(game, 3);
        game.mobs[pig].position = displaced;
        game.tick_carts();
        let crossed = game.carts[0].position;
        assert!(crossed.x >= 16.0, "{crossed:?}");
        game.sync_riders();
        let pig = mob_index(game, 3);
        assert_eq!(game.mobs[pig].position.x, crossed.x);
        assert_eq!(game.mobs[pig].extra.mount, Some(cart));
    });
}
#[test]
#[ignore = "daily"]
fn displaced_rider_stays_linked_to_a_lazy_mob_vehicle() {
    with_game(|game| {
        game.player = None;
        game.load_ticking_neighbourhood(1, 0);
        game.update_chunk_tickets();
        assert!(game.entity_ticking_area()(15, 4));
        assert!(!game.entity_ticking_area()(16, 4));

        assert!(game.run_command(
            r#"summon horse 16.5 200 4.5 {UUID:[I;255,1,0,4],NoAI:1b,Tame:1b,Passengers:[{id:"minecraft:zombie",UUID:[I;255,1,0,5],NoAI:1b}]}"#
        ));
        let rider = mob_index(game, 5);
        let horse = game.mobs[mob_index(game, 4)].id;
        assert_eq!(game.mobs[rider].extra.mount, Some(horse));

        let displaced = Vec3::new(15.5, 201.0, 4.5);
        let velocity = Vec3::new(-1.0, 0.0, 0.0);
        game.mobs[rider].position = displaced;
        game.mobs[rider].velocity = velocity;
        let age = game.mobs[rider].age;
        game.tick_creature_entities().unwrap();
        let rider = mob_index(game, 5);
        assert_eq!(
            game.mobs[rider].age, age,
            "a lazy mount's rider does not tick"
        );
        assert_eq!(game.mobs[rider].position, displaced);
        assert_eq!(game.mobs[rider].extra.mount, Some(horse));

        assert!(game.run_command("forceload add 16 0"));
        game.update_chunk_tickets();
        assert!(game.entity_ticking_area()(16, 4));
        game.sync_riders();
        let rider = mob_index(game, 5);
        assert_eq!(game.mobs[rider].position.x, 16.5);
        assert_eq!(game.mobs[rider].extra.mount, Some(horse));
    });
}
#[test]
#[ignore = "daily"]
fn h255_real_honey_piston_lifecycle_clears_mob_ground_before_second_drag() {
    with_game(|game| {
        game.world.game_time = 0;
        for cmd in [
            "gamerule spawn_mobs false",
            "gamerule random_tick_speed 0",
            "gamerule advance_time false",
            "setblock 3 201 4 piston[facing=east]",
            "setblock 4 201 4 honey_block",
            "setblock 4 201 12 honey_block",
            "setblock 12 200 12 piston[facing=up]",
            "setblock 12 201 12 stone",
            "summon husk 4.5 202 4.5 {UUID:[I;255,1,0,1],Health:10f,NoAI:1b,NoGravity:1b,OnGround:1b,Motion:[0d,0d,0d]}",
            "summon husk 4.5 202 12.5 {UUID:[I;255,1,0,2],Health:10f,NoAI:1b,NoGravity:1b,OnGround:1b,Motion:[0d,0d,0d]}",
            "summon husk 12.5 202 12.5 {UUID:[I;255,1,0,3],Health:10f,NoAI:1b,NoGravity:1b,OnGround:0b,Motion:[0d,0d,0d]}",
        ] {
            assert!(game.run_command(cmd), "{cmd}");
        }
        let main = mob_index(game, 1);
        let idle = mob_index(game, 2);
        let vertical = mob_index(game, 3);
        let id = game.mobs[main].id;
        let age = game.mobs[main].age;
        assert!(game.mobs[main].on_ground);
        assert!(game.mobs[idle].on_ground);
        assert!(!game.mobs[vertical].on_ground);
        assert_eq!(game.mobs[main].position, Vec3::new(4.5, 202.0, 4.5));
        assert_eq!(
            game.res
                .facts()
                .get(game.world.block(4, 201, 4))
                .name
                .as_ref(),
            "minecraft:honey_block"
        );
        assert!(game.run_command("setblock 3 201 5 redstone_block"));
        assert!(game.run_command("setblock 13 200 12 redstone_block"));
        let mut failures = Vec::new();
        for tick in 1..=2 {
            game.world.game_time += 1;
            game.update_chunk_tickets();
            assert!(game.entity_ticking_area()(4, 4));
            game.tick_blocks().unwrap();
            game.tick_creature_entities().unwrap();
            // Real block-entity ticker generates and drains the piston pushes.
            game.tick_moving_pistons().unwrap();
            let p = game
                .block_ticks
                .moving_pistons
                .iter()
                .find(|(p, _)| *p == BlockPos::new(5, 201, 4))
                .expect("real moving honey block");
            assert_eq!(p.1.progress, 0.5 * tick as f32);
            assert_eq!(
                p.1.moved_state,
                game.pack
                    .assets
                    .registry
                    .default_state("minecraft:honey_block")
                    .unwrap()
            );
            assert_eq!(game.mobs[main].id, id);
            assert_eq!(game.uuid_for(id), [255, 1, 0, 1]);
            assert_eq!(game.mobs[main].age, age + tick);
            assert!(game.mobs[main].no_ai);
            assert_eq!(game.mobs[main].health, 10.0);
            assert_eq!(game.mobs[main].velocity, Vec3::ZERO);
            if game.mobs[main].on_ground {
                failures.push(format!("tick{tick}: actual Mob still grounded"));
            }
            if game.mobs[main].position != Vec3::new(5.0, 202.0, 4.5) {
                failures.push(format!(
                    "tick{tick}: position {:?}",
                    game.mobs[main].position
                ));
            }
            if game.mob_tree_nbt(main).get("OnGround") != Some(&horizon_core::nbt::Tag::Byte(0)) {
                failures.push(format!("tick{tick}: saved ground is stale"));
            }
            assert_eq!(game.mobs[idle].position, Vec3::new(4.5, 202.0, 12.5));
            assert!(game.mobs[idle].on_ground);
            assert_eq!(
                game.mobs[vertical].position,
                Vec3::new(12.5, if tick == 1 { 202.51 } else { 203.01 }, 12.5)
            );
            assert!(!game.mobs[vertical].on_ground);
        }
        assert!(
            failures.is_empty(),
            "actual lifecycle failures: {failures:#?}"
        );
    });
}
// Added source/unit controls; these do not extend the Java live contract.
fn added_mob(game: &mut Game<'_>, n: i32, kind: &str, no_ai: bool, x: f64) -> usize {
    let tame = if kind == "horse" { ",Tame:1b" } else { "" };
    assert!(game.run_command(&format!("summon {kind} {x} 202 4.5 {{UUID:[I;255,1,0,{n}],Health:10f,NoAI:{}b,NoGravity:1b,OnGround:1b,Motion:[0d,0d,0d]{tame}}}",i32::from(no_ai))));
    let i = mob_index(game, n);
    assert_eq!(game.mobs[i].no_ai, no_ai);
    assert!(game.mobs[i].on_ground);
    assert_eq!(game.uuid_for(game.mobs[i].id), [255, 1, 0, n]);
    i
}
fn added_push(game: &mut Game<'_>, i: usize, movement: Vec3) {
    let m = &game.mobs[i];
    let (bounds, at, step, ground) = (
        m.bounds(),
        [m.position.x, m.position.z],
        m.max_up_step(&game.motion.attributes),
        m.on_ground,
    );
    game.move_pushed(
        MoveWho::Entity(EntityHandle::Mob(i)),
        bounds,
        at,
        step,
        ground,
        movement,
        Direction::East,
        &mut Vec::new(),
    );
}
/// `PistonMovingBlockEntity.moveEntityByPiston` checks the pushed body's
/// blocks immediately, even when only its edge enters water.
#[test]
#[ignore = "daily"]
fn a_piston_push_into_water_breaks_a_mobs_fall_immediately() {
    with_game(|game| {
        assert!(game.run_command("setblock 5 202 4 water"));
        for (n, x, fall) in [(1, 4.5, 0.0), (2, 8.5, 5.0)] {
            let i = added_mob(game, n, "pig", true, x);
            game.mobs[i].fall_distance = 5.0;
            added_push(game, i, Vec3::new(0.25, 0.0, 0.0));
            assert_eq!(game.mobs[i].position.x, x + 0.25);
            assert_eq!(game.mobs[i].fall_distance, fall, "at x={x}");
        }
    });
}

/// The final quarter block raises the dry landing from one point of
/// damage to two. The shallow water first touched on landing erases both.
#[test]
#[ignore = "daily"]
fn a_downward_piston_push_checks_the_fall_when_the_mob_lands() {
    with_game(|game| {
        assert!(game.run_command("setblock 4 200 4 water[level=7]"));
        for (n, x, health) in [(1, 4.5, 10.0), (2, 8.5, 8.0)] {
            let i = added_mob(game, n, "pig", true, x);
            game.mobs[i].position.y = 200.25;
            game.mobs[i].on_ground = false;
            game.mobs[i].fall_distance = 4.875;
            added_push(game, i, Vec3::new(0.0, -0.5, 0.0));
            assert_eq!(game.mobs[i].position.y, 200.0);
            assert_eq!(game.mobs[i].fall_distance, 0.0);
            assert_eq!(game.mobs[i].health, health, "at x={x}");
        }
    });
}

/// The native `Entity.move(SELF)` displacement takes the x leg first.
/// The second pig's straight diagonal would hit water, but its actual path is dry.
#[test]
#[ignore = "daily"]
fn a_mod_move_breaks_a_fall_only_on_the_axes_it_crosses() {
    with_game(|game| {
        assert!(game.run_command("setblock 6 202 4 water"));
        assert!(game.run_command("setblock 10 202 6 water"));
        for (n, x, fall) in [(1, 4.5, 0.0), (2, 8.5, 5.0)] {
            let i = added_mob(game, n, "pig", true, x);
            game.mobs[i].fall_distance = 5.0;
            let pig = game.entity(game.mobs[i].id).unwrap();
            assert!(game.entity_move_self(pig, [3.0, 0.0, 3.0]));
            assert_eq!(game.mobs[i].position, Vec3::new(x + 3.0, 202.0, 7.5));
            assert_eq!(game.mobs[i].fall_distance, fall, "at x={x}");
        }
    });
}

/// `Entity.move(PISTON, …)` of a stand a cobweb holds: the push is not scaled, but it
/// uses up the multiplier and stops the stand, so its next own move is free.
#[test]
#[ignore = "daily"]
fn a_piston_push_of_a_stuck_stand_is_whole_and_clears_the_multiplier() {
    with_game(|game| {
        assert!(game.run_command("summon armor_stand 8.5 202 4.5 {Motion:[0d,0d,0d]}"));
        let web = Vec3::new(0.25, f64::from(0.05_f32), 0.25);
        let stand = &mut game.armor_stands[0];
        stand.stuck = web;
        stand.velocity = Vec3::new(0.1, 0.0, 0.0);
        let (bounds, at, ground) = (
            stand.bounds(),
            [stand.position.x, stand.position.z],
            stand.on_ground,
        );
        game.move_pushed(
            MoveWho::Entity(EntityHandle::ArmorStand(0)),
            bounds,
            at,
            0.0,
            ground,
            Vec3::new(0.3, 0.0, 0.0),
            Direction::East,
            &mut Vec::new(),
        );
        let stand = &game.armor_stands[0];
        assert!(
            (stand.position.x - 8.8).abs() < 1.0e-9,
            "the whole push: x {}",
            stand.position.x
        );
        assert_eq!(stand.stuck, Vec3::ZERO, "the push used the multiplier");
        assert_eq!(stand.velocity, Vec3::ZERO, "and stopped the stand");
    });
}

#[test]
#[ignore = "daily"]
fn a_spectral_arrow_under_two_moving_glass_blocks_falls_on_the_first_push() {
    with_game(|game| {
        let tick = |game: &mut Game<'_>| {
            game.world.game_time += 1;
            game.update_chunk_tickets();
            game.tick_blocks().unwrap();
            game.tick_creature_entities().unwrap();
            game.tick_moving_pistons().unwrap();
        };
        assert!(game.run_command("setblock 3 210 4 piston[facing=east]"));
        assert!(game.run_command("fill 4 210 4 5 210 4 white_stained_glass"));
        assert!(game.run_command("summon spectral_arrow 4.99 208.7 4.5 {Motion:[0d,1.5d,0d]}"));
        tick(game);
        tick(game);
        let arrow = &game.creatures.projectiles[0];
        assert!(arrow.arrow.as_ref().unwrap().in_ground);

        // In 26.4.1 the near glass pushes the arrow right under the far
        // glass. Neither block holds it there during the same push.
        assert!(game.run_command("setblock 2 210 4 redstone_block"));
        tick(game);
        let arrow = &game.creatures.projectiles[0];
        assert!((arrow.position.x - 5.5).abs() < 1.0e-9);
        assert!(!arrow.arrow.as_ref().unwrap().in_ground);
        assert!(!arrow.stuck);
    });
}

/// `AbstractArrow.move` after a push the collisions cut to nothing: a stuck
/// arrow with nothing within 0.06 of it starts falling all the same.
#[test]
#[ignore = "daily"]
fn a_stuck_arrow_whose_push_a_wall_stops_falls_when_nothing_holds_it() {
    with_game(|game| {
        assert!(game.run_command("setblock 6 202 4 minecraft:stone"));
        game.creatures.projectiles.clear();
        assert!(game.run_command("summon minecraft:arrow 5.75 202.5 4.5 {NoGravity:0b}"));
        let i = game
            .creatures
            .projectiles
            .iter()
            .position(|p| p.arrow.is_some())
            .expect("the arrow");
        game.creatures.projectiles.update(i, |p| {
            p.velocity = Vec3::ZERO;
            p.stuck = true;
            p.arrow.as_mut().unwrap().in_ground = true;
        });
        let p = &game.creatures.projectiles[i];
        let (bounds, at) = (p.bounds(), [p.position.x, p.position.z]);
        let before = p.position;
        game.move_pushed(
            MoveWho::Entity(EntityHandle::Projectile(i)),
            bounds,
            at,
            0.0,
            false,
            Vec3::new(0.3, 0.0, 0.0),
            Direction::East,
            &mut Vec::new(),
        );
        let p = &game.creatures.projectiles[i];
        assert_eq!(p.position, before, "the stone stops the push");
        assert!(
            !p.arrow.as_ref().unwrap().in_ground,
            "nothing holds it, so it falls"
        );
    });
}
/// `moveEntityByPiston`'s `applyEffectsFromBlocks` returns for an entity
/// without physics (`Entity.isAffectedByBlocks`): honey beside the push
/// slides a falling arrow, not one with `noPhysics`.
#[test]
#[ignore = "daily"]
fn a_pushed_arrow_without_physics_ignores_the_honey_beside_it() {
    with_game(|game| {
        assert!(game.run_command("setblock 6 202 4 minecraft:honey_block"));
        let mut pushed = |no_physics: bool| {
            game.creatures.projectiles.clear();
            assert!(game.run_command("summon minecraft:arrow 7.22 202.3 4.4"));
            let i = game
                .creatures
                .projectiles
                .iter()
                .position(|p| p.arrow.is_some())
                .expect("the arrow");
            game.creatures.projectiles.update(i, |p| {
                p.velocity = Vec3::new(0.0, -0.5, 0.0);
                p.arrow.as_mut().unwrap().no_physics = no_physics;
            });
            let p = &game.creatures.projectiles[i];
            let (bounds, at) = (p.bounds(), [p.position.x, p.position.z]);
            game.move_pushed(
                MoveWho::Entity(EntityHandle::Projectile(i)),
                bounds,
                at,
                0.0,
                false,
                Vec3::new(0.0, 0.0, 0.1),
                Direction::South,
                &mut Vec::new(),
            );
            game.creatures.projectiles[i].velocity
        };
        assert_eq!(pushed(false), Vec3::new(0.0, -0.12740000247955321, 0.0));
        assert_eq!(pushed(true), Vec3::new(0.0, -0.5, 0.0));
    });
}
/// `makeStuckInBlock` forgets the fall at each block a push goes through, so
/// powder snow holds a projectile that met a cobweb first. Alone, its 0.9 high
/// shape is below the box.
#[test]
#[ignore = "daily"]
fn powder_snow_after_a_cobweb_in_one_push_holds_a_projectile_that_fell_far() {
    with_game(|game| {
        let web = Vec3::new(0.25, f64::from(0.05_f32), 0.25);
        let snow = Vec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32));
        for (near, far, held) in [
            ("cobweb", "powder_snow", snow),
            ("powder_snow", "cobweb", web),
        ] {
            game.creatures.projectiles.clear();
            assert!(game.run_command(&format!("setblock 7 202 4 {near}")));
            assert!(game.run_command(&format!("setblock 7 202 5 {far}")));
            assert!(game.run_command("summon snowball 6.8 202.92 5.0 {fall_distance:3d}"));
            let p = &game.creatures.projectiles[0];
            let (bounds, at) = (p.bounds(), [p.position.x, p.position.z]);
            game.move_pushed(
                MoveWho::Entity(EntityHandle::Projectile(0)),
                bounds,
                at,
                0.0,
                false,
                Vec3::new(0.3, 0.0, 0.0),
                Direction::East,
                &mut Vec::new(),
            );
            let p = &game.creatures.projectiles[0];
            assert_eq!(p.position.x, 6.8 + 0.3, "{near} then {far}");
            assert_eq!(p.stuck_speed, held, "{near} then {far}");
            assert_eq!(p.fall_distance, 0.0, "{near} then {far}");
        }
    });
}
/// `Entity.checkSupportingBlock` reads the fall too: a cart pushed down on
/// powder snow after a far fall rests on it.
#[test]
#[ignore = "daily"]
fn a_cart_pushed_down_on_powder_snow_after_a_far_fall_is_supported_by_it() {
    with_game(|game| {
        assert!(game.run_command("setblock 6 202 4 powder_snow"));
        assert!(game.run_command("summon minecart 6.5 203.1 4.5 {fall_distance:3d}"));
        let cart = &game.carts[0];
        let (bounds, at) = (cart.bounds(), [cart.position.x, cart.position.z]);
        game.move_pushed(
            MoveWho::Entity(EntityHandle::Cart(0)),
            bounds,
            at,
            0.0,
            false,
            Vec3::new(0.0, -0.5, 0.0),
            Direction::Down,
            &mut Vec::new(),
        );
        let cart = &game.carts[0];
        assert!(cart.on_ground);
        assert_eq!(
            cart.support.supporting_block,
            Some(BlockPos::new(6, 202, 4))
        );
    });
}
/// `moveEntityByPiston` applies the block effects itself: frogspawn breaks in the push of a
/// falling block that takes it out of the cell, before its own tick, and not in a push of TNT.
#[test]
#[ignore = "daily"]
fn a_piston_pushes_a_falling_block_through_frogspawn() {
    with_game(|game| {
        let mut spawn_is_left = |entity: &str| {
            assert!(game.run_command("setblock 5 202 4 minecraft:frogspawn"));
            assert!(game.run_command(&format!("summon minecraft:{entity}")));
            let handle = game
                .entity_handles()
                .into_iter()
                .find(|h| matches!(h, EntityHandle::Falling(_) | EntityHandle::Tnt(_)))
                .expect("the pushed entity");
            let (bounds, at) = with_entity!(game, handle, e => (e.bounds(), e.position()));
            game.move_pushed(
                MoveWho::Entity(handle),
                bounds,
                [at.x, at.z],
                0.0,
                false,
                Vec3::new(0.51, 0.0, 0.0),
                Direction::East,
                &mut Vec::new(),
            );
            let left = game.world.block(5, 202, 4);
            game.falling.clear();
            game.tnts.clear();
            &*game.res.facts().get(left).name == "minecraft:frogspawn"
        };
        let sand = "falling_block 6.4 202 4.5 {BlockState:\"minecraft:sand\",Time:1}";
        assert!(!spawn_is_left(sand));
        assert!(spawn_is_left("tnt 6.4 202 4.5"));
    });
}
#[test]
#[ignore = "daily"]
fn a_client_zero_move_keeps_the_last_vertical_contact() {
    with_role_game(crate::game::execution_role::ExecutionRole::Client, |game| {
        assert!(game.run_command("setblock 10 199 4 air"));
        assert!(game.run_command("setblock 11 199 4 blue_ice"));
        assert!(game.run_command("summon tnt 10.96 200 4.5 {fuse:80}"));
        let area = game.tnts[0].bounds();
        game.lid_push(Lid::Box, area, Vec3::new(0.0, -0.1, 0.0));
        assert!(game.run_command("setblock 10 199 4 gold_block"));
        game.lid_push(Lid::Box, area, Vec3::ZERO);
        let tnt = &game.tnts[0];
        assert!(tnt.on_ground);
        let on = game.legacy_on_pos(tnt.position, tnt.support.supporting_block);
        assert_eq!([on.x, on.y, on.z], [11, 199, 4]);
    });
}

#[test]
#[ignore = "daily"]
fn h255_added_tnt_authority_and_exhausted_budget() {
    use crate::game::execution_role::ExecutionRole;
    for role in [
        ExecutionRole::Client,
        ExecutionRole::IntegratedServer,
        ExecutionRole::DedicatedServer,
    ] {
        with_role_game(role, |game| {
            assert!(game.run_command("setblock 5 199 5 slime_block"));
            assert!(game.run_command("summon tnt 5.5 200.5 5.5 {fuse:80,Motion:[0d,-0.4d,0d]}"));
            let push = |game: &mut Game<'_>, movement| {
                let tnt = &game.tnts[0];
                game.move_pushed(
                    MoveWho::Entity(EntityHandle::Tnt(0)),
                    tnt.bounds(),
                    [tnt.position.x, tnt.position.z],
                    0.0,
                    tnt.on_ground,
                    movement,
                    Direction::Down,
                    &mut Vec::new(),
                );
            };
            push(game, Vec3::ZERO);
            assert_eq!(game.tnts[0].position.y, 200.5);
            assert_eq!(game.tnts[0].velocity.y, -0.4);
            push(game, Vec3::new(0.0, -0.51, 0.0));
            let expected = if role.is_client() {
                0.0_f64
            } else {
                0.3510000138133766
            };
            assert_eq!(game.tnts[0].velocity.y.to_bits(), expected.to_bits());
            game.tnts[0].position.y = 200.5;
            game.tnts[0].velocity.y = -0.4;
            push(game, Vec3::new(0.0, -0.51, 0.0));
            assert_eq!(game.tnts[0].position.y, 200.5);
            assert_eq!(game.tnts[0].velocity.y, -0.4);
        });
    }
}
#[test]
#[ignore = "daily"]
fn h255_added_no_request_and_exhausted_budget_keep_state() {
    with_game(|game| {
        let i = added_mob(game, 20, "horse", true, 8.5);
        added_push(game, i, Vec3::ZERO);
        assert!(game.mobs[i].on_ground);
        assert_eq!(game.mobs[i].position, Vec3::new(8.5, 202.0, 4.5));
        assert!(game.run_command("ride @s mount 000000ff-0000-0001-0000-000000000014"));
        assert_eq!(game.riding, Some(game.mobs[i].id));
        added_push(game, i, Vec3::new(0.51, 0.0, 0.0));
        assert!(game.mobs[i].on_ground, "occupied path remains excluded");
        assert_eq!(game.mobs[i].position, Vec3::new(9.01, 202.0, 4.5));
        assert!(game.run_command("setblock 9 201 4 slime_block"));
        game.mobs[i].position.y = 202.25;
        game.mobs[i].velocity = Vec3::new(0.0, -1.0, 0.0);
        game.mobs[i].sync_position = false;
        added_push(game, i, Vec3::new(0.0, -0.5, 0.0));
        assert_eq!(
            game.mobs[i].velocity.y, 0.0,
            "occupied restitution stays outside this slice"
        );
        assert!(!game.mobs[i].sync_position);
        assert!(game.run_command("ride @s dismount"));
        assert!(game.riding.is_none());
        assert!(game.mobs[i].rider.is_none());
        assert!(game.mobs[i].extra.rider.is_none());
        assert!(game.mobs[i].extra.mount.is_none());
        assert!(!game.mobs[i].extra.passenger);
        let before = game.mobs[i].position;
        added_push(game, i, Vec3::new(0.25, 0.0, 0.0));
        assert_eq!(
            game.mobs[i].position, before,
            "real same-tick piston budget is exhausted"
        );
        assert!(
            game.mobs[i].on_ground,
            "limitedZERO precedes the ground update"
        );
    });
}
#[test]
#[ignore = "daily"]
fn h255_added_blocked_request_updates_ground_before_tiny_return() {
    with_game(|game| {
        assert!(game.run_command("fill 9 202 4 9 204 4 stone"));
        // Match the existing Mob::bounds_at f32 width boundary exactly.
        let width = game.res.mob_types().get("minecraft:husk").unwrap().width as f32;
        let x = 9.0 - f64::from(width) * 0.5;
        let i = added_mob(game, 21, "husk", true, x);
        assert_eq!(game.mobs[i].bounds().max_position().x, 9.0);
        let before = game.mobs[i].position;
        added_push(game, i, Vec3::new(0.25, 0.0, 0.0));
        assert_eq!(
            game.mobs[i].position, before,
            "actual loaded wall blocks the nonzero request"
        );
        assert!(
            !game.mobs[i].on_ground,
            "Entity.move ground ordering, source/unit-only coverage"
        );
    });
}
#[test]
#[ignore = "daily"]
fn h255_added_client_role_ai_and_vertical_ground_state() {
    use crate::game::execution_role::ExecutionRole as Role;
    for (role, no_ai, movement, on_ground) in [
        (Role::Client, true, Vec3::new(0.25, 0.0, 0.0), true),
        (
            Role::IntegratedServer,
            false,
            Vec3::new(0.25, 0.0, 0.0),
            true,
        ),
        (
            Role::IntegratedServer,
            true,
            Vec3::new(0.0, 0.25, 0.0),
            false,
        ),
    ] {
        with_role_game(role, |game| {
            let i = added_mob(game, 22, "husk", no_ai, 8.5);
            let before = game.mobs[i].position;
            added_push(game, i, movement);
            assert_eq!(game.mobs[i].position, before.add_vector(movement));
            assert_eq!(game.mobs[i].on_ground, on_ground);
        });
    }
}

#[test]
#[ignore = "daily"]
fn h255_added_partial_push_reads_slime_after_the_position_changes() {
    with_game(|game| {
        assert!(game.run_command("setblock 8 201 4 slime_block"));
        let i = added_mob(game, 23, "iron_golem", true, 8.5);
        game.mobs[i].position.y = 202.25;
        game.mobs[i].velocity = Vec3::new(0.0, -1.0, 0.0);
        game.mobs[i].sync_position = false;
        added_push(game, i, Vec3::new(0.0, -0.5, 0.0));
        assert_eq!(game.mobs[i].position, Vec3::new(8.5, 202.0, 4.5));
        assert!(game.mobs[i].velocity.y > 0.9);
        assert!(game.mobs[i].sync_position);
    });
}

/// `Entity.move` by a piston uses up what a cobweb did to an orb, unscaled, and stops it. A
/// second cobweb behind the first holds it again.
#[test]
#[ignore = "daily"]
fn a_piston_pushes_an_orb_out_of_a_cobweb() {
    for (beyond, stuck) in [("structure_void", 0.0), ("cobweb", 0.25)] {
        with_game(|game| {
            assert!(game.run_command("setblock 3 210 4 piston[facing=east]"));
            assert!(game.run_command("setblock 4 210 4 cobweb"));
            assert!(game.run_command(&format!("setblock 5 210 4 {beyond}")));
            assert!(game.run_command("summon experience_orb 4.5 210.5 4.5 {Value:3}"));
            game.orbs[0].stuck = Vec3::new(0.25, f64::from(0.05_f32), 0.25);
            game.orbs[0].velocity = Vec3::new(0.0, -0.03, 0.0);
            assert!(game.run_command("setblock 2 210 4 redstone_block"));
            for _ in 0..4 {
                game.world.game_time += 1;
                game.update_chunk_tickets();
                game.tick_blocks().unwrap();
                game.tick_moving_pistons().unwrap();
            }
            let orb = &game.orbs[0];
            assert!(orb.position.x > 5.0, "{beyond}");
            assert_eq!((orb.stuck.x, orb.velocity), (stuck, Vec3::ZERO), "{beyond}");
        });
    }
}
