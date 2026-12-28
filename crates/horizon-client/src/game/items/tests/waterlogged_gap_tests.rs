//! `Item.getPlayerPOVHitResult`'s `SOURCE_ONLY` ray clips a waterlogged block's fluid shape
//! along with its outline (`BlockGetter.clip`), so an empty bucket aimed through the gap of
//! a fence or bars takes the water in that block.
use super::*;
use crate::game::game_tests::tests::server_game;
use horizon_client::chunk::Chunk;
use horizon_client::motion::PlayerMotion;
use horizon_core::geometry::Vec3;
use horizon_core::position::ChunkPos;

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let mut game = server_game(resources);
    game.build_registries();
    game.world
        .chunks
        .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    game.selected = 0;
    game.set_mode_id(0);
    game
}

fn set(game: &mut Game<'_>, pos: [i32; 3], block: &str, waterlogged: bool) {
    let registry = &game.pack.assets.registry;
    let default = registry.default_state(block).unwrap();
    let mut state = registry.state(default).unwrap().clone();
    if waterlogged {
        state.properties.insert("waterlogged".into(), "true".into());
    }
    let state = registry.resolve(&state).unwrap();
    game.world.set(pos[0], pos[1], pos[2], state).unwrap();
}

fn stand(game: &mut Game<'_>, at: [f64; 3], pitch: f32) {
    let at = Vec3::new(at[0], at[1], at[2]);
    game.player = Some(PlayerMotion::new(game.motion, at).unwrap());
    (game.yaw, game.pitch) = (0.0, pitch);
}

#[test]
#[ignore = "daily"]
fn a_bucket_takes_the_water_in_the_gap_of_a_waterlogged_block() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let (top, under) = ([8, 100, 8], [8, 99, 8]);
    // The block looked down on, where in it, and which cell gives its water.
    for (block, waterlogged, x, from) in [
        ("minecraft:iron_bars", true, 8.2, top),
        ("minecraft:oak_fence", true, 8.2, top),
        // On the post itself, as before.
        ("minecraft:oak_fence", true, 8.5, top),
        // Dry ones let the ray through to the source under them.
        ("minecraft:iron_bars", false, 8.2, under),
        ("minecraft:oak_fence", false, 8.2, under),
    ] {
        set(&mut game, top, block, waterlogged);
        set(&mut game, under, "minecraft:water", false);
        stand(&mut game, [x, 101.0, 8.2], 90.0);
        if x == 8.5 {
            stand(&mut game, [x, 101.0, 8.5], 90.0);
        }
        let bucket = ItemStack::new("minecraft:bucket", 1);
        game.inventory[0] = Some(bucket.clone());
        let case = format!("{block} at {x}, waterlogged: {waterlogged}");
        assert_eq!(game.bucket_hit().map(|h| h.pos), Some(from), "{case}");
        game.use_tool(&bucket, true).unwrap();
        let held = game.held().map(|s| &*s.item);
        assert_eq!(held, Some("minecraft:water_bucket"), "{case}");
        let facts = game.res.facts();
        let wet = |p: [i32; 3]| facts.get(game.world.block(p[0], p[1], p[2])).fluid != Fluid::None;
        assert_eq!(wet(top), waterlogged && from != top, "{case}");
        assert_eq!(wet(under), from != under, "{case}");
        assert_eq!(&*game.block_name(top), block, "{case}: it stays");
    }
}

/// Forgets the shapes `FlowingFluid.getShape` kept, as a new game has none.
fn forget_shapes(game: &Game<'_>) {
    *game.res.motion().fluids.shapes.lock().unwrap() = Default::default();
}

/// Puts the player's eyes at `eye`.
fn look_from(game: &mut Game<'_>, eye: [f64; 3], pitch: f32) {
    stand(game, eye, pitch);
    let height = game.aim().unwrap().0[1] - eye[1];
    stand(game, [eye[0], eye[1] - height, eye[2]], pitch);
}

/// `FlowingFluid.getShape` keeps the shape of a fluid state's first query: 8/9 tall in the open,
/// the whole block under more water, and from then on the same wherever the source is.
#[test]
#[ignore = "daily"]
fn the_water_in_a_waterlogged_block_keeps_the_height_of_its_first_query() {
    // Its own resources: they hold the shapes.
    let mut resources = None;
    let mut game = game(&mut resources);
    let (bars, above, behind) = ([8, 100, 9], [8, 101, 9], [8, 100, 10]);
    set(&mut game, bars, "minecraft:iron_bars", true);
    set(&mut game, behind, "minecraft:stone", false);
    // Level with the bars' cell, at `height` in it, looking south past the post.
    let hit = |game: &mut Game<'_>, height: f64| {
        look_from(game, [8.2, 100.0 + height, 8.5], 0.0);
        game.bucket_hit().map(|h| h.pos)
    };
    forget_shapes(&game);
    assert_eq!(hit(&mut game, 0.8), Some(bars), "in the water");
    assert_eq!(hit(&mut game, 0.95), Some(behind), "over the water");
    set(&mut game, above, "minecraft:water", false);
    assert_eq!(hit(&mut game, 0.95), Some(behind), "8/9 is kept");
    forget_shapes(&game);
    assert_eq!(hit(&mut game, 0.95), Some(bars), "under more water first");
    set(&mut game, above, "minecraft:air", false);
    assert_eq!(hit(&mut game, 0.95), Some(bars), "the whole block is kept");
}

/// The bucket rays of tools/test_world_ray_parity.py: the block and face `bucket_hit` picks
/// against the ones the actual `BlockGetter.clip` returned. Only the harness sets
/// HORIZON_BUCKET_RAYS=INPUT,VANILLA; without it there is nothing to compare.
#[test]
fn bucket_rays_match_vanilla() {
    let Some(spec) = std::env::var_os("HORIZON_BUCKET_RAYS") else {
        return;
    };
    let spec = spec.to_string_lossy();
    let (input, vanilla) = spec.split_once(',').expect("INPUT,VANILLA");
    let input = std::fs::read_to_string(input).unwrap();
    let vanilla = std::fs::read_to_string(vanilla).unwrap();
    assert_eq!(input.lines().count(), vanilla.lines().count());
    let mut resources = None;
    let mut game = game(&mut resources);
    let mut wrong = Vec::new();
    for (case, expected) in input.lines().zip(vanilla.lines()) {
        let case: serde_json::Value = serde_json::from_str(case).unwrap();
        if case["fresh"].as_bool().unwrap() {
            forget_shapes(&game);
        }
        let number = |v: &serde_json::Value| v.as_f64().unwrap();
        let cells: Vec<([i32; 3], String, bool)> = case["cells"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                let pos = std::array::from_fn(|i| c[i].as_i64().unwrap() as i32);
                let block = format!("minecraft:{}", c[3].as_str().unwrap());
                (pos, block, c[4].as_bool().unwrap())
            })
            .collect();
        for (pos, block, waterlogged) in &cells {
            set(&mut game, *pos, block, *waterlogged);
        }
        let eye = std::array::from_fn(|i| number(&case["eye"][i]));
        look_from(&mut game, eye, number(&case["pitch"]) as f32);
        game.yaw = number(&case["yaw"]) as f32;
        let hit = game.bucket_hit().map_or("miss".to_owned(), |h| {
            let face = match h.face {
                [0, -1, 0] => "down",
                [0, 1, 0] => "up",
                [0, 0, -1] => "north",
                [0, 0, 1] => "south",
                [-1, 0, 0] => "west",
                _ => "east",
            };
            format!("{} {} {} {face}", h.pos[0], h.pos[1], h.pos[2])
        });
        if hit != expected {
            wrong.push(format!("{}: {hit}, vanilla {expected}", case["name"]));
        }
        for (pos, ..) in &cells {
            set(&mut game, *pos, "minecraft:air", false);
        }
    }
    assert!(
        wrong.is_empty(),
        "{} differ:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}
