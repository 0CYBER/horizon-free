//! `PhantomSpawner.tick` tests the player's position with `Level.canSeeSky`,
//! "sky light 15 here" (`BlockAndLightGetter.canSeeSky`), not a scan for a
//! full collision cube above. Glass and stained glass are full collision cubes
//! the sky light passes, so phantoms spawn under them; stone, water (which
//! damps the light) and a bottom slab (whose up face occludes the sky-light
//! column) do not. The world is lit by the vanilla light engine, not by hand.
use crate::game::*;
use horizon_client::chunk::Chunk;
use horizon_client::light::{LightTables, apply_lighting, light_chunk};
use std::sync::Arc;

/// The prepared resources, or `None` where CI has none (the test then skips).
fn resources() -> Option<std::path::PathBuf> {
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        });
    (root.join("occlusion.nbt").is_file() && root.join("entity-types.json").is_file())
        .then_some(root)
}

/// A server's game on `root`: hard difficulty, a long-inhabited chunk, the
/// player at (2.5, 99, 2.5), midnight (sky darken 11) and a fixed level seed.
fn game<'a>(root: &std::path::Path, resources: &'a mut Option<Arc<Resources>>) -> Game<'a> {
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        Vec::new(),
        None,
        root,
        &settings,
        std::time::Instant::now(),
        false,
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.to_path_buf();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut game = Game::new(
        res,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command("difficulty hard"));
    for x in -1..=0 {
        for z in -1..=0 {
            game.world
                .chunks
                .insert((x, z), Arc::new(Chunk::empty(x, z)));
        }
    }
    // `getCurrentDifficultyAt`: an old chunk is harder, so every attempt
    // passes `isHarderThan(random * 3)` and the seed decides only the spawn.
    game.world.inhabited.insert((0, 0), 3_600_000);
    game.world.day_time = 18000;
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 99.0, 2.5)).unwrap());
    game.stats.custom("time_since_rest", i32::MAX);
    game.world.random.set_seed(0x5EED);
    game
}

/// The sky light under a 5×5 roof of `roof` at y=100 (`None`: open sky), lit by
/// `tables`, and the phantoms 64 spawn attempts make for the player under it.
fn attempt(game: &mut Game<'_>, tables: &LightTables, roof: Option<&str>) -> (i32, Vec<Vec3>) {
    let mut chunk = Chunk::empty(0, 0);
    if let Some(roof) = roof {
        let state = game.pack.assets.registry.default_state(roof).unwrap().0;
        for x in 0..5 {
            for z in 0..5 {
                chunk.set(x, 100, z, state);
            }
        }
    }
    let region = [
        [None, None, None],
        [None, Some(&chunk), None],
        [None, None, None],
    ];
    let lights = light_chunk(&region, tables, true);
    apply_lighting(&mut chunk, lights);
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    game.mobs.clear();
    let mut spawned = Vec::new();
    // `random.nextInt(timeSinceRest) >= 72000` almost always passes at
    // `i32::MAX`; 64 attempts leave no room for the draw to decide the test.
    for _ in 0..64 {
        game.stats.set_phantom_tick(0);
        game.spawn_phantoms();
        spawned = game
            .mobs
            .iter()
            .filter(|m| m.species() == horizon_client::mobs::Species::Phantom)
            .map(|m| m.position)
            .collect();
        if !spawned.is_empty() {
            break;
        }
    }
    (i32::from(game.world.light(2, 99, 2) >> 4), spawned)
}

#[test]
#[ignore = "daily"]
fn phantoms_spawn_under_a_glass_roof() {
    let Some(root) = resources() else { return };
    let mut resources = None;
    let mut game = game(&root, &mut resources);
    let tables = LightTables::load(&root, &game.pack.assets.registry, game.res.facts()).unwrap();

    // Open night sky.
    let (sky, phantoms) = attempt(&mut game, &tables, None);
    assert_eq!(sky, 15, "open sky light");
    assert!(!phantoms.is_empty(), "open sky spawns phantoms");

    // Full collision cubes the sky light still passes.
    for roof in ["minecraft:glass", "minecraft:red_stained_glass"] {
        let (sky, phantoms) = attempt(&mut game, &tables, Some(roof));
        assert_eq!(sky, 15, "{roof} passes the sky light down");
        assert!(!phantoms.is_empty(), "phantoms spawn under {roof}");
        // `playerPos.above(20 + nextInt(15)).east(-10 + nextInt(21))...`
        for at in phantoms {
            assert!(
                (119.0..=133.0).contains(&at.y) && (at.x - 2.0).abs() <= 10.5,
                "{at:?} is not in the spawn box above the player"
            );
        }
    }
}

/// Fill every cell `PhantomSpawner` can pick for the player at (2, 99, 2)
/// (`above(20 + nextInt(15)).east(-10 + nextInt(21)).south(...)`) with
/// `block`, then run spawn attempts until one lands. The box is restored
/// to air afterwards.
fn attempt_in_filled_box(game: &mut Game<'_>, block: &str) -> Vec<Vec3> {
    let state = game.pack.assets.registry.default_state(block).unwrap().0;
    let air = game
        .pack
        .assets
        .registry
        .default_state("minecraft:air")
        .unwrap()
        .0;
    let fill_box = |game: &mut Game<'_>, fill: u32| {
        for x in -8..=12 {
            for y in 119..=133 {
                for z in -8..=12 {
                    game.world
                        .set(x, y, z, horizon_world::registry::BlockStateId(fill))
                        .unwrap();
                }
            }
        }
    };
    fill_box(game, state);
    game.mobs.clear();
    let mut spawned = Vec::new();
    for _ in 0..64 {
        game.stats.set_phantom_tick(0);
        game.spawn_phantoms();
        spawned = game
            .mobs
            .iter()
            .filter(|m| m.species() == horizon_client::mobs::Species::Phantom)
            .map(|m| m.position)
            .collect();
        if !spawned.is_empty() {
            break;
        }
    }
    fill_box(game, air);
    spawned
}

#[test]
#[ignore = "daily"]
fn phantoms_spawn_where_vanilla_empty_spawn_block_allows_the_cell() {
    let Some(root) = resources() else { return };
    let mut resources = None;
    let mut game = game(&root, &mut resources);
    let tables = LightTables::load(&root, &game.pack.assets.registry, game.res.facts()).unwrap();
    // Lit open-sky chunk (0, 0) so the player sees the sky.
    let (sky, _) = attempt(&mut game, &tables, None);
    assert_eq!(sky, 15, "open sky light");

    // `NaturalSpawner.isValidEmptySpawnBlock` rejects only a full collision
    // shape, a signal source, a non-empty fluid,
    // `PREVENT_MOB_SPAWNING_INSIDE` and a block dangerous to a phantom.
    // A torch, carpet or plant occupying the spawn cell still spawns.
    for block in [
        "minecraft:torch",
        "minecraft:white_carpet",
        "minecraft:short_grass",
    ] {
        let phantoms = attempt_in_filled_box(&mut game, block);
        assert!(
            !phantoms.is_empty(),
            "phantoms spawn in a {block} cell vanilla accepts"
        );
    }
    for block in [
        "minecraft:stone",
        "minecraft:redstone_torch",
        "minecraft:water",
        "minecraft:fire",
        "minecraft:rail",
    ] {
        let phantoms = attempt_in_filled_box(&mut game, block);
        assert!(
            phantoms.is_empty(),
            "no phantom spawns in a {block} cell vanilla rejects"
        );
    }
}

#[test]
#[ignore = "daily"]
fn no_phantoms_under_a_roof_the_sky_light_does_not_reach() {
    let Some(root) = resources() else { return };
    let mut resources = None;
    let mut game = game(&root, &mut resources);
    let tables = LightTables::load(&root, &game.pack.assets.registry, game.res.facts()).unwrap();

    // Stone stops the light; water and ice damp it by a level; a bottom slab
    // is no full cube yet its up face occludes the sky-light column.
    for roof in [
        "minecraft:stone",
        "minecraft:water",
        "minecraft:ice",
        "minecraft:stone_slab",
    ] {
        let (sky, phantoms) = attempt(&mut game, &tables, Some(roof));
        assert!(sky < 15, "{roof} keeps the sky light out, got {sky}");
        assert!(phantoms.is_empty(), "no phantom under {roof}");
    }
}
