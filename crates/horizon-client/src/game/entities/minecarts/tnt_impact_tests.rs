use super::{CartKind, Minecart};
use crate::game::native_entity_refs::tests::with_game;
use horizon_core::geometry::Vec3;

/// Ticks a moving TNT cart until it stops or blows up; true when it
/// blew up.
fn runs_into_the_wall(rails: bool, at: Vec3, velocity: Vec3) -> bool {
    let mut result = false;
    with_game(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let rail = registry.default_state("minecraft:rail").unwrap();
        let mut east_west = registry.state(rail).unwrap().clone();
        east_west
            .properties
            .insert("shape".into(), "east_west".into());
        let rail = registry.id(&east_west).unwrap();
        for x in 0..16 {
            for z in 0..16 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
        for z in 0..16 {
            game.world.set(9, 64, z, stone).unwrap();
            game.world.set(9, 65, z, stone).unwrap();
        }
        if rails {
            for x in 1..9 {
                game.world.set(x, 64, 8, rail).unwrap();
            }
        }
        let mut cart = Minecart::new(1, CartKind::Tnt, at);
        cart.velocity = velocity;
        for _ in 0..40 {
            if !game.tick_cart(&mut cart, [0.0; 2], 0, &mut super::CartIndex::default()) {
                result = true;
                break;
            }
        }
    });
    result
}

#[test]
#[ignore = "daily"]
fn a_powered_rail_pushes_a_resting_cart_away_from_soul_sand() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    let registry = &game.pack.assets.registry;
    let rail = registry.default_state("minecraft:powered_rail").unwrap();
    let mut state = registry.state(rail).unwrap().clone();
    state.properties.insert("shape".into(), "east_west".into());
    state.properties.insert("powered".into(), "true".into());
    let rail = registry.id(&state).unwrap();
    game.world.set(5, 64, 8, rail).unwrap();
    for (block, pushed) in [
        ("minecraft:soul_sand", true),
        ("minecraft:stone", true),
        ("minecraft:oak_slab", false),
    ] {
        let id = registry.default_state(block).unwrap();
        game.world.set(4, 64, 8, id).unwrap();
        let push = game.redstone_direction([5, 64, 8], super::Shape::EastWest);
        assert_eq!(push.x == 1.0, pushed, "{block}");
    }
    // `isRedstoneConductor(level, pos)`, not the state's static flag: a
    // shulker box whose lid is moving no longer conducts, so it pushes
    // nothing; closed, it conducts like any full block.
    let shulker = registry.default_state("minecraft:shulker_box").unwrap();
    game.world.set(4, 64, 8, shulker).unwrap();
    game.be_anims.shulkers.insert(
        [4, 64, 8],
        horizon_client::block_entity_anim::Shulker {
            progress: 0.5,
            ..Default::default()
        },
    );
    let push = game.redstone_direction([5, 64, 8], super::Shape::EastWest);
    assert_eq!(push.x, 0.0, "an opening shulker box pushes nothing");
    game.be_anims
        .shulkers
        .get_mut(&[4, 64, 8])
        .unwrap()
        .progress = 0.0;
    let push = game.redstone_direction([5, 64, 8], super::Shape::EastWest);
    assert_eq!(push.x, 1.0, "a closed shulker box conducts");
}

#[test]
#[ignore = "daily"]
fn a_tnt_cart_stopped_head_on_by_a_wall_does_not_blow_up() {
    // OldMinecartBehavior.moveAlongTrack: the move zeroes the blocked x
    // and the track's re-pointing scales what is left, so MinecartTNT
    // reads no speed at the wall.
    assert!(!runs_into_the_wall(
        true,
        Vec3::new(3.5, 64.0, 8.5),
        Vec3::new(0.4, 0.0, 0.0)
    ));
}

#[test]
#[ignore = "daily"]
fn a_tnt_cart_off_its_rails_glancing_off_a_wall_blows_up() {
    // comeOffTrack keeps the delta the move resolved: the wall zeroes x,
    // z goes on at over a tenth of a block a tick.
    assert!(runs_into_the_wall(
        false,
        Vec3::new(8.3, 64.0, 4.5),
        Vec3::new(0.4, 0.0, 0.4)
    ));
}

#[test]
#[ignore = "daily"]
fn a_cart_on_a_slope_presses_a_plate_at_its_temporary_position() {
    // OldMinecartBehavior.moveAlongTrack places the cart at the rail's top
    // height, moves it horizontally (Entity.move records the step) and settles
    // it on the slope; the tick's applyEffectsFromBlocks still sweeps the step.
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    let registry = &game.pack.assets.registry.clone();
    let stone = registry.default_state("minecraft:stone").unwrap();
    let plate = registry
        .default_state("minecraft:oak_pressure_plate")
        .unwrap();
    let rail = registry.default_state("minecraft:rail").unwrap();
    let mut slope = registry.state(rail).unwrap().clone();
    slope
        .properties
        .insert("shape".into(), "ascending_east".into());
    let rail = registry.id(&slope).unwrap();
    for x in 0..16 {
        for z in 0..16 {
            game.world.set(x, 63, z, stone).unwrap();
        }
    }
    game.world.set(5, 64, 8, rail).unwrap();
    game.world.set(6, 64, 8, stone).unwrap();
    game.world.set(6, 65, 8, plate).unwrap();
    let mut cart = Minecart::new(1, CartKind::Rideable, Vec3::new(5.5, 64.5, 8.5));
    cart.velocity = Vec3::new(0.4, 0.0, 0.0);
    game.carts.push(cart.clone());
    assert!(game.tick_cart(&mut cart, [0.0; 2], 0, &mut super::CartIndex::default()));
    let powered = registry
        .state(game.world.block(6, 65, 8))
        .unwrap()
        .properties
        .get("powered")
        .cloned();
    assert_eq!(
        powered.as_deref(),
        Some("true"),
        "{:?}",
        registry.state(game.world.block(6, 65, 8))
    );
}

/// A cart blocked by a fence on a slope sits below the plate on the fence,
/// but `AbstractMinecart.move` sweeps its blocks while it is still at the
/// rail's top height, so the plate clocks on and off.
#[test]
#[ignore = "daily"]
fn a_cart_resting_against_a_fence_keeps_toggling_the_plate_above_it() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    let registry = &game.pack.assets.registry.clone();
    let stone = registry.default_state("minecraft:stone").unwrap();
    let fence = registry.default_state("minecraft:oak_fence").unwrap();
    let plate = registry
        .default_state("minecraft:oak_pressure_plate")
        .unwrap();
    let rail = registry.default_state("minecraft:rail").unwrap();
    let mut slope = registry.state(rail).unwrap().clone();
    slope
        .properties
        .insert("shape".into(), "ascending_east".into());
    let slope = registry.id(&slope).unwrap();
    for x in 0..16 {
        for z in 0..16 {
            game.world.set(x, 62, z, stone).unwrap();
        }
    }
    game.world.set(0, 64, 8, fence).unwrap();
    game.world.set(0, 65, 8, plate).unwrap();
    game.world.set(1, 63, 8, stone).unwrap();
    game.world.set(1, 64, 8, slope).unwrap();
    game.world.set(2, 64, 8, stone).unwrap();
    game.world.set(2, 65, 8, rail).unwrap();
    game.carts.push(Minecart::new(
        1,
        CartKind::Rideable,
        Vec3::new(1.9, 64.9, 8.5),
    ));
    // Scheduled ticks and carts only run in lit, surrounded chunks near a
    // player.
    game.settings.simulation_distance = 4;
    game.settings.render_distance = 12;
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(8.5, 70.0, 12.5)).unwrap(),
    );
    for cx in -2..=2 {
        for cz in -2..=2 {
            if (cx, cz) != (0, 0) {
                let mut chunk = horizon_client::chunk::Chunk::empty(cx, cz);
                chunk.lit = true;
                game.world
                    .chunks
                    .insert((cx, cz), std::sync::Arc::new(chunk));
                game.block_ticks
                    .add_empty_chunk(horizon_core::position::ChunkPos::new(cx, cz))
                    .unwrap();
            }
        }
    }
    let mut center = (**game.world.chunks.get(&(0, 0)).unwrap()).clone();
    center.lit = true;
    game.world
        .chunks
        .insert((0, 0), std::sync::Arc::new(center));
    game.update_chunk_tickets();
    let mut edges = 0;
    let mut last = false;
    for _ in 0..200 {
        game.world.game_time += 1;
        game.tick_carts_now().unwrap();
        game.tick_blocks().unwrap();
        let on = registry
            .state(game.world.block(0, 65, 8))
            .unwrap()
            .properties
            .get("powered")
            .is_some_and(|v| v == "true");
        if on != last {
            edges += 1;
            last = on;
        }
    }
    assert!(edges >= 4, "the plate changed {edges} times in 200 ticks");
}
