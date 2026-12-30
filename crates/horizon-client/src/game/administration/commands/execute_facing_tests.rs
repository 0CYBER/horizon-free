//! `execute facing` (`CommandSourceStack.facing`) wraps its yaw with
//! `Mth.wrapDegrees`, and `execute positioned over` uses `Heightmap.NOT_AIR`,
//! which skips cave air and void air as well as air, and the heightmap block
//! tags rather than `BlockState.isSolid()`.
use super::*;
use crate::game::game_tests::tests::server_game;

/// A pig summoned at a known place takes the rotation `rotate` gives it.
fn summoned_pig(game: &mut Game<'_>) -> u32 {
    assert!(game.run_command("summon minecraft:pig 0.5 100 0.5"));
    game.mobs.last().expect("the pig is in the level").id
}

#[test]
#[ignore = "daily"]
fn facing_wraps_and_uses_mth_atan2() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let pig = summoned_pig(&mut game);
    // `Entity.forceSetRotation` of a relative `~` gives back the source's
    // rotation, so the mob's yaw is the one `facing` computed. The bits are
    // `CommandSourceStack.facing`'s output on vanilla 26.3. A horizontal
    // target's pitch is not checked: `rotate ~ ~` adds +0.0 to it, which
    // vanilla does too and which turns -0.0 into +0.0.
    for (target, yaw, pitch) in [
        // atan2(-1, 1) - 90 = -135, which `Mth.wrapDegrees` keeps: 225 is the
        // same direction but not the value vanilla stores.
        ("1.5 64 -0.5", 0xc307_0000u32, None),
        // -225 wraps to 135.
        ("-0.5 64 -0.5", 0x4307_0000, None),
        // `Mth.atan2` is the table approximation, not `Math.atan2`: -45.000004.
        ("1.5 64 1.5", 0xc234_0001, None),
        // A 3-4-5 target: -36.86964.
        ("3.5 64 4.5", 0xc213_7a83, None),
        // Above the source: -26.565033, -77.39556.
        ("1.5 74 2.5", 0xc1d4_8530, Some(0xc29a_ca87u32)),
    ] {
        assert!(game.run_command("rotate @e[type=minecraft:pig,limit=1] 0 0"));
        assert!(
            game.run_command(&format!(
                "execute positioned 0.5 64 0.5 facing {target} run rotate @e[type=minecraft:pig,limit=1] ~ ~"
            )),
            "{target}"
        );
        let mob = game.mobs.iter().find(|m| m.id == pig).unwrap();
        assert_eq!(mob.yaw.to_bits(), yaw, "yaw for {target}");
        if let Some(pitch) = pitch {
            assert_eq!(mob.head_pitch.to_bits(), pitch, "pitch for {target}");
        }
    }
}

#[test]
#[ignore = "daily"]
fn over_world_surface_skips_cave_air_and_void_air() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let registry = &game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    let cave_air = registry.default_state("minecraft:cave_air").unwrap();
    let void_air = registry.default_state("minecraft:void_air").unwrap();
    // Stone at y=60, then cave air, void air or nothing up to y=70: the
    // `world_surface` height is 61 in all three columns.
    for (x, above) in [(0, Some(cave_air)), (1, Some(void_air)), (2, None)] {
        game.world.set(x, 60, 0, stone).unwrap();
        if let Some(state) = above {
            for y in 61..=70 {
                game.world.set(x, y, 0, state).unwrap();
            }
        }
    }
    for x in [0, 1, 2] {
        assert!(
            game.run_command(&format!(
                "execute positioned {x}.5 100 0.5 positioned over world_surface run summon minecraft:pig ~ ~ ~"
            )),
            "column {x}"
        );
    }
    let heights: Vec<f64> = game.mobs.iter().map(|m| m.position.y).collect();
    assert_eq!(heights, [61.0, 61.0, 61.0]);
}

#[test]
#[ignore = "daily"]
fn over_motion_heightmaps_pass_through_cobwebs_and_bamboo_saplings() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let registry = &game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    // Both are `forceSolidOn()` (`BlockState.isSolid()`), but neither is in
    // `#blocks_motion_in_heightmap`: vanilla's OCEAN_FLOOR, MOTION_BLOCKING and
    // MOTION_BLOCKING_NO_LEAVES end at the stone below them, WORLD_SURFACE on
    // top of them.
    let cobweb = registry.default_state("minecraft:cobweb").unwrap();
    let sapling = registry.default_state("minecraft:bamboo_sapling").unwrap();
    for (x, above) in [(0, cobweb), (1, sapling)] {
        game.world.set(x, 60, 0, stone).unwrap();
        game.world.set(x, 61, 0, above).unwrap();
    }
    let kinds = [
        "ocean_floor",
        "motion_blocking",
        "motion_blocking_no_leaves",
        "world_surface",
    ];
    for x in [0, 1] {
        for kind in kinds {
            assert!(
                game.run_command(&format!(
                    "execute positioned {x}.5 100 0.5 positioned over {kind} run summon minecraft:pig ~ ~ ~"
                )),
                "column {x}, {kind}"
            );
        }
    }
    let heights: Vec<f64> = game.mobs.iter().map(|m| m.position.y).collect();
    assert_eq!(heights, [61.0, 61.0, 61.0, 62.0, 61.0, 61.0, 61.0, 62.0]);
}

/// `Level.getHeight`: inside -30000000 <= x, z < 30000000 the column is
/// scanned; outside it the answer is the sea level + 1 for every heightmap
/// type, even when the chunk past the edge is loaded and has blocks. The
/// inside edge columns go through `execute positioned over` itself; past
/// the edge `/summon` refuses the position (`isInSpawnableBounds`), so the
/// outside columns read `heightmap_at` directly.
#[test]
#[ignore = "daily"]
fn over_outside_the_world_edge_is_sea_level_plus_one() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let registry = &game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    // Stone at y=60 in every column: a scan answers 61.
    let inside = [(-30_000_000, -30_000_000), (29_999_999, 29_999_999)];
    let outside = [
        (30_000_000, 0),
        (0, 30_000_000),
        (-30_000_001, 0),
        (0, -30_000_001),
    ];
    for &(x, z) in inside.iter().chain(&outside) {
        game.world.chunks.insert(
            (x >> 4, z >> 4),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(x >> 4, z >> 4)),
        );
        game.world.set(x, 60, z, stone).unwrap();
    }
    for &(x, z) in &inside {
        assert!(
            game.run_command(&format!(
                "execute positioned {} 100 {} positioned over world_surface run summon minecraft:pig ~ ~ ~",
                f64::from(x) + 0.5,
                f64::from(z) + 0.5
            )),
            "column ({x}, {z})"
        );
        let height = game.heightmap_at("world_surface", x, z);
        assert_eq!(height, 61, "inside ({x}, {z})");
    }
    let heights: Vec<f64> = game.mobs.iter().map(|m| m.position.y).collect();
    assert_eq!(heights, [61.0, 61.0]);
    let sea_plus_one = game.dim.sea_level() + 1;
    for &(x, z) in &outside {
        for kind in [
            "world_surface",
            "ocean_floor",
            "motion_blocking",
            "motion_blocking_no_leaves",
        ] {
            assert_eq!(
                game.heightmap_at(kind, x, z),
                sea_plus_one,
                "{kind} outside ({x}, {z})"
            );
        }
    }
}
