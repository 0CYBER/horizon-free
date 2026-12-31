use crate::game::execution_role::ExecutionRole;
use crate::game::{Dim, native_entity_refs::tests::with_game};
use horizon_client::chunk::Chunk;
use horizon_client::vanillagen::{TerrainResources, VanillaTerrain};
use horizon_protocol::connection::Pipe;
use mod_api::StructureSearch;
use mod_api::{BiomeSearch, LevelRef, WorldEpoch};
use std::sync::Arc;

fn paint_biome(game: &mut crate::game::Game<'_>, name: &str) {
    let biome = world_biomes!(game).id(name);
    let mut chunk = Chunk::empty(0, 0);
    for y in 0..chunk.sections.len() as i32 * 4 {
        for x in 0..4 {
            for z in 0..4 {
                chunk.set_biome_cell(x, y, z, biome);
            }
        }
    }
    game.world.chunks.insert((0, 0), Arc::new(chunk));
}

#[test]
#[ignore = "daily"]
fn biome_reads_follow_live_cells_parked_levels_and_client_login_without_loading() {
    with_game(|game| {
        let overworld = game.level("minecraft:overworld").unwrap();
        paint_biome(game, "minecraft:plains");
        let before = (game.world.chunks.len(), game.streaming.pending());
        assert_eq!(
            overworld.biome_at(game, [8, 64, 8]).as_deref(),
            Some("minecraft:plains")
        );
        assert_eq!(overworld.biome_at(game, [31, 64, 31]), None);
        assert_eq!(before, (game.world.chunks.len(), game.streaming.pending()));
        paint_biome(game, "minecraft:desert");
        assert_eq!(
            overworld.biome_at(game, [8, 64, 8]).as_deref(),
            Some("minecraft:desert")
        );
        game.enter_level(Dim::Nether).unwrap();
        assert_eq!(
            overworld.biome_at(game, [8, 64, 8]).as_deref(),
            Some("minecraft:desert"),
            "parked level's cells"
        );
        game.enter_level(Dim::Overworld).unwrap();
        let stale = LevelRef::new(
            WorldEpoch::new(overworld.epoch().get() + 1),
            overworld.dimension(),
        );
        assert_eq!(stale.biome_at(game, [8, 64, 8]), None);

        game.options.execution_role = ExecutionRole::Client;
        game.options.dedicated = None;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "BiomeReadTest").unwrap();
        assert_eq!(
            overworld.client_biome(game, [8, 64, 8]),
            None,
            "not logged in"
        );
        game.remote.as_mut().unwrap().logged_in = true;
        paint_biome(game, "minecraft:snowy_plains");
        let client_level = game.level("minecraft:overworld").unwrap();
        let before = (game.world.chunks.len(), game.streaming.pending());
        assert_eq!(
            client_level.client_biome(game, [8, 64, 8]).as_deref(),
            Some("minecraft:snowy_plains")
        );
        assert_eq!(client_level.client_biome(game, [31, 64, 31]), None);
        let foreign = LevelRef::new(client_level.epoch(), mod_api::DimensionKey::NETHER);
        assert_eq!(foreign.client_biome(game, [8, 64, 8]), None);
        assert_eq!(before, (game.world.chunks.len(), game.streaming.pending()));
        game.remote.as_mut().unwrap().logged_in = false;
        assert_eq!(
            client_level.client_biome(game, [8, 64, 8]),
            None,
            "logged out"
        );
    });
}

#[test]
#[ignore = "daily"]
fn floor_reads_real_collision_shapes_and_refuses_unloaded_positions() {
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let slab = registry.default_state("minecraft:oak_slab").unwrap();
        let fence = registry.default_state("minecraft:oak_fence").unwrap();
        for (x, block, height, above) in [
            (2, stone, 1.0, 0.0),
            (5, slab, 0.5, f64::NEG_INFINITY),
            (8, fence, 1.5, 0.5),
        ] {
            game.world.set(x, 100, 8, block).unwrap();
            assert_eq!(level.block_floor_height(game, [x, 100, 8]), Some(height));
            assert_eq!(level.block_floor_height(game, [x, 101, 8]), Some(above));
        }
        assert_eq!(
            level.block_floor_height(game, [12, 100, 8]),
            Some(f64::NEG_INFINITY)
        );
        let before = (game.world.chunks.len(), game.streaming.pending());
        assert_eq!(level.block_floor_height(game, [32, 100, 8]), None);
        assert_eq!(
            level.block_floor_height(game, [8, game.world.top_y(), 8]),
            None
        );
        assert_eq!(before, (game.world.chunks.len(), game.streaming.pending()));
        game.enter_level(Dim::Nether).unwrap();
        assert_eq!(
            level.block_floor_height(game, [5, 100, 8]),
            Some(0.5),
            "parked collision shapes"
        );
        let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        assert_eq!(stale.block_floor_height(game, [5, 100, 8]), None);
    });
}

#[test]
#[ignore = "daily"]
fn environment_floats_read_time_weather_and_the_biome_at_a_position() {
    with_game(|game| {
        let overworld = game.level("minecraft:overworld").unwrap();
        paint_biome(game, "minecraft:plains");
        game.world.weather.rain_level = (0.0, 0.0);
        game.world.weather.thunder_level = (0.0, 0.0);
        let sun = |game: &crate::game::Game<'_>| {
            overworld.environment_float(game, "minecraft:visual/sky_light_factor", [8.5, 64.0, 8.5])
        };
        // data/minecraft/timeline/day.json: 1.0 from 730 to 11270, 0.24 from 13140 to 22860.
        game.world.day_time = 6000;
        assert_eq!(sun(game), Some(1.0));
        assert_eq!(
            overworld.environment_float(game, "visual/sky_light_factor", [8.5, 64.0, 8.5]),
            Some(1.0),
            "the namespace may be left out"
        );
        game.world.day_time = 18000;
        assert_eq!(sun(game), Some(0.24));
        game.world.day_time = 6000;
        game.world.weather.rain_level = (1.0, 1.0);
        let rainy = sun(game).unwrap();
        assert!(rainy < 1.0, "rain dims the sky: {rainy}");
        game.world.weather.rain_level = (0.0, 0.0);
        // The biome layer: pale_garden.json sets audio/music_volume to 0.
        let music = |game: &crate::game::Game<'_>| {
            overworld.environment_float(game, "audio/music_volume", [8.5, 64.0, 8.5])
        };
        assert_eq!(music(game), Some(1.0));
        paint_biome(game, "minecraft:pale_garden");
        assert_eq!(music(game), Some(0.0));
        assert_eq!(
            overworld.environment_float(game, "visual/sky_color", [8.5, 64.0, 8.5]),
            None,
            "not a float"
        );
        assert_eq!(
            overworld.environment_float(game, "visual/nothing", [0.0; 3]),
            None
        );
        let stale = LevelRef::new(
            WorldEpoch::new(overworld.epoch().get() + 1),
            overworld.dimension(),
        );
        assert_eq!(
            stale.environment_float(game, "visual/sky_light_factor", [0.0; 3]),
            None
        );

        game.options.execution_role = ExecutionRole::Client;
        game.options.dedicated = None;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "EnvironmentReadTest").unwrap();
        game.remote.as_mut().unwrap().logged_in = true;
        let level = game.level("minecraft:overworld").unwrap();
        paint_biome(game, "minecraft:pale_garden");
        let pos = [8.5, 64.0, 8.5];
        assert_eq!(
            level.environment_float(game, "audio/music_volume", pos),
            Some(0.0),
            "the client's copy of the biome"
        );
        paint_biome(game, "minecraft:plains");
        assert_eq!(
            level.environment_float(game, "audio/music_volume", pos),
            Some(1.0)
        );
    });
}

#[test]
#[ignore = "daily"]
fn environment_values_are_typed_and_answer_for_a_clients_level() {
    use mod_api::{EnvironmentValue as V, MoonPhase};

    with_game(|game| {
        let pos = [8.5, 64.0, 8.5];
        let overworld = game.level("minecraft:overworld").unwrap();
        paint_biome(game, "minecraft:plains");
        game.world.weather.rain_level = (0.0, 0.0);
        game.world.weather.thunder_level = (0.0, 0.0);
        let read =
            |game: &crate::game::Game<'_>, id: &str| overworld.environment_value(game, id, pos);
        // Noon of the first day, then a day later: data/minecraft/timeline/moon.json.
        game.world.day_time = 6000;
        assert_eq!(
            read(game, "visual/moon_phase"),
            Some(V::MoonPhase(MoonPhase::FullMoon))
        );
        game.world.day_time = 4 * 24000 + 6000;
        assert_eq!(
            read(game, "minecraft:visual/moon_phase"),
            Some(V::MoonPhase(MoonPhase::NewMoon))
        );
        game.world.day_time = 6000;
        assert_eq!(
            read(game, "visual/sky_light_factor"),
            Some(V::Float(1.0)),
            "a float as environment_float reads it"
        );
        // plains.json: #78a7ff, untouched at noon.
        let plains = [0x78, 0xa7, 0xff].map(|c: u8| f32::from(c) / 255.0);
        assert_eq!(read(game, "visual/sky_color"), Some(V::Rgb(plains)));
        assert!(matches!(read(game, "visual/cloud_color"), Some(V::Rgba(_))));
        assert_eq!(
            read(game, "gameplay/water_evaporates"),
            Some(V::Bool(false))
        );
        assert!(matches!(
            read(game, "gameplay/eyeblossom_open"),
            Some(V::TriState(_))
        ));
        assert_eq!(read(game, "gameplay/monsters_burn"), Some(V::Bool(true)));
        for id in [
            "audio/ambient_sounds",
            "audio/background_music",
            "gameplay/villager_activity",
            "visual/nothing",
            "other:visual/sky_color",
        ] {
            assert_eq!(read(game, id), None, "{id}");
        }
        game.enter_level(Dim::Nether).unwrap();
        let nether = game.level("minecraft:the_nether").unwrap();
        assert_eq!(
            nether.environment_value(game, "gameplay/water_evaporates", pos),
            Some(V::Bool(true))
        );
        assert_eq!(
            read(game, "visual/sky_color"),
            Some(V::Rgb(plains)),
            "a parked level"
        );
        game.enter_level(Dim::Overworld).unwrap();

        game.options.execution_role = ExecutionRole::Client;
        game.options.dedicated = None;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "EnvironmentValueTest").unwrap();
        assert_eq!(read(game, "visual/sky_color"), None, "not logged in yet");
        game.remote.as_mut().unwrap().logged_in = true;
        paint_biome(game, "minecraft:desert");
        let level = game.level("minecraft:overworld").unwrap();
        let read = |game: &crate::game::Game<'_>, id: &str| level.environment_value(game, id, pos);
        assert!(
            matches!(read(game, "visual/fog_color"), Some(V::Rgb(_))),
            "the client's own level"
        );
        assert_eq!(
            read(game, "gameplay/water_evaporates"),
            Some(V::Bool(false))
        );
        assert_eq!(
            read(game, "gameplay/monsters_burn"),
            None,
            "an attribute a server does not send"
        );
        assert!(
            nether
                .environment_value(game, "visual/fog_color", pos)
                .is_none(),
            "only the level the client is in"
        );
    });
}

#[test]
#[ignore = "daily"]
fn sky_and_logical_height_read_the_named_dimension_and_client_state() {
    use horizon_client::chunk::LevelShape;

    with_game(|game| {
        let overworld = game.level("minecraft:overworld").unwrap();
        assert_eq!(overworld.logical_height(game), Some(384));
        for time in [0, 6000, 12000, 18000, 24000] {
            game.world.day_time = time;
            assert_eq!(overworld.get_sky_darken(game), Some(game.sky_darken()));
        }
        game.world.day_time = 6000;
        game.world.weather.rain_level = (0.0, 0.0);
        game.world.weather.thunder_level = (0.0, 0.0);
        game.enter_level(Dim::Nether).unwrap();
        let nether = game.level("minecraft:the_nether").unwrap();
        assert_eq!(nether.logical_height(game), Some(128));
        assert_eq!(
            nether.height(game),
            Some((0, 256)),
            "logical and build heights differ"
        );
        assert_eq!(nether.get_sky_darken(game), Some(11));
        // The vanilla fixture records clear midnight as 11 and half-rain noon as 1.
        // Change the shared state while the Overworld snapshot stays parked at noon.
        game.world.day_time = 18000;
        assert_eq!(overworld.day_time(game), Some(18000));
        assert_eq!(overworld.get_sky_darken(game), Some(11));
        game.world.day_time = 6000;
        game.world.weather.rain_level = (0.5, 0.5);
        assert_eq!(overworld.get_sky_darken(game), Some(1));
        assert_eq!(nether.get_sky_darken(game), Some(11));
        assert_eq!(game.dim, Dim::Nether, "a read does not swap levels");
        let parked = game.levels.parked_world_of("minecraft:overworld").unwrap();
        assert_eq!(
            parked.day_time, 6000,
            "the parked snapshot is not rewritten"
        );
        assert_eq!(parked.weather.levels(1.0), (0.0, 0.0));
        game.enter_level(Dim::Overworld).unwrap();
        game.world.day_time = 6000;
        assert_eq!(nether.logical_height(game), Some(128));
        assert_eq!(
            nether.get_sky_darken(game),
            Some(11),
            "parked level keeps its dimension's sky"
        );
        // The End's own branch of Game::sky_darken: the vanilla vectors record 0 at every time.
        game.enter_level(Dim::End).unwrap();
        for time in [0, 1234, 6000, 12500, 18000] {
            game.world.day_time = time;
            assert_eq!(game.sky_darken(), 0, "the End at {time}");
        }
        game.enter_level(Dim::Overworld).unwrap();
        game.world.day_time = 6000;
        let stale = LevelRef::new(
            WorldEpoch::new(overworld.epoch().get() + 1),
            overworld.dimension(),
        );
        assert_eq!(stale.logical_height(game), None);
        assert_eq!(stale.get_sky_darken(game), None);

        game.options.execution_role = ExecutionRole::Client;
        game.options.dedicated = None;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "SkyReadTest").unwrap();
        assert_eq!(overworld.logical_height(game), None, "not logged in");
        game.remote.as_mut().unwrap().logged_in = true;
        game.world.shape = LevelShape::new(-128, 512, 256, true, false).unwrap();
        let level = game.level("minecraft:overworld").unwrap();
        assert_eq!(
            level.logical_height(game),
            Some(256),
            "client's own dimension shape"
        );
        assert_eq!(level.get_sky_darken(game), Some(game.sky_darken()));
        assert_eq!(
            nether.logical_height(game),
            None,
            "another dimension isn't visible to a client"
        );
    });
}

fn terrain_locator(
    game: &crate::game::Game<'_>,
    seed: i64,
    dimension: &str,
) -> Arc<VanillaTerrain> {
    let directory = game.options.resources.join("worldgen");
    let terrain = VanillaTerrain::for_dimension(
        TerrainResources {
            data: Some(&game.pack.data_changes),
            dir: &directory,
            registry: &game.pack.assets.registry,
            biomes: world_biomes!(game),
            item_data: &game.res.core.item_data,
        },
        seed,
        dimension,
    )
    .unwrap();
    Arc::new(terrain)
}

#[test]
#[ignore = "daily"]
fn closest_biome_uses_the_named_generator_without_loading_resident_chunks() {
    with_game(|game| {
        game.enter_level(Dim::Nether).unwrap();
        let terrain = terrain_locator(game, 12345, "minecraft:the_nether");
        game.end.set_locator(Some(terrain));
        let nether = game.level("minecraft:the_nether").unwrap();
        let parameters = BiomeSearch::new([8, 64, 8], 0, 32, 64);
        let before = (game.world.chunks.len(), game.streaming.pending());
        let found = nether
            .find_closest_biome(game, "#minecraft:is_nether", parameters)
            .expect("all Nether source biomes match");
        assert_eq!(
            found.position,
            [8, 64, 8],
            "vanilla samples the origin first"
        );
        assert!(
            [
                "minecraft:nether_wastes",
                "minecraft:soul_sand_valley",
                "minecraft:crimson_forest",
                "minecraft:warped_forest",
                "minecraft:basalt_deltas"
            ]
            .contains(&found.biome.as_str())
        );
        assert_eq!(
            nether.find_closest_biome(game, "minecraft:plains", parameters),
            None
        );
        assert_eq!(
            nether.find_closest_biome(game, "minecraft:no_such_biome", parameters),
            None
        );
        assert_eq!(
            nether.find_closest_biome(
                game,
                "#minecraft:is_nether",
                BiomeSearch::new([0, 64, 0], -1, 32, 64)
            ),
            None
        );
        assert_eq!(
            nether.find_closest_biome(
                game,
                "#minecraft:is_nether",
                BiomeSearch::new([0, 64, 0], 32, 0, 64)
            ),
            None
        );
        // The old public boundary accepted these calls and could panic or hang.
        let huge_step = nether
            .find_closest_biome(
                game,
                "#minecraft:is_nether",
                BiomeSearch::new([0, 64, 0], 0, 32, i32::MAX),
            )
            .expect("a step larger than the build height samples only the origin");
        assert_eq!(huge_step.position, [0, 64, 0]);
        for parameters in [
            BiomeSearch::new([0, 64, 0], i32::MAX, 1, 1),
            BiomeSearch::new([0, 64, 0], 128, 1, i32::MAX),
            BiomeSearch::new([0, 64, 0], 16, 1, 1),
            BiomeSearch::new([0, 64, 0], 0, 32, 0),
            BiomeSearch::new([0, 64, 0], 0, 32, -1),
        ] {
            assert_eq!(
                nether.find_closest_biome(game, "#minecraft:is_nether", parameters),
                None,
                "invalid or over-budget input must be refused even if the origin matches"
            );
        }
        assert_eq!(before, (game.world.chunks.len(), game.streaming.pending()));
        game.enter_level(Dim::Overworld).unwrap();
        let parked = nether
            .find_closest_biome(game, "#minecraft:is_nether", parameters)
            .unwrap();
        assert_eq!(parked, found, "parked level retains its generator and seed");
        let stale = LevelRef::new(
            WorldEpoch::new(nether.epoch().get() + 1),
            nether.dimension(),
        );
        assert_eq!(
            stale.find_closest_biome(game, "#minecraft:is_nether", parameters),
            None
        );
    });
}

/// The nearest stronghold lies on vanilla's first ring: 3 strongholds at
/// `4 * 32 + (nextDouble - 0.5) * 32 * 2.5` chunks from the origin, 88 to 168
/// (`ConcentricRingsStructurePlacement` with distance 32), each then moved
/// to a biome it may start in within 112 blocks.
#[test]
#[ignore = "daily"]
fn nearest_structure_uses_the_named_generator_without_loading_resident_chunks() {
    with_game(|game| {
        let terrain = terrain_locator(game, 12345, "minecraft:overworld");
        game.end.set_locator(Some(terrain));
        let overworld = game.level("minecraft:overworld").unwrap();
        let before = (game.world.chunks.len(), game.streaming.pending());
        let search = StructureSearch::new([0, 64, 0], 100);
        let found = overworld
            .find_nearest_structure(game, "minecraft:stronghold", search)
            .expect("every Overworld has strongholds");
        assert_eq!(found.structure, "minecraft:stronghold");
        let [x, y, z] = found.position;
        assert_eq!(y, 0, "the start chunk's corner at y 0");
        assert_eq!((x.rem_euclid(16), z.rem_euclid(16)), (0, 0));
        // `findBiomeHorizontal` then moves each ring position up to 112 blocks.
        let chunks = f64::from(x.div_euclid(16)).hypot(f64::from(z.div_euclid(16)));
        assert!((81.0..=175.0).contains(&chunks), "{chunks} chunks out");
        assert_eq!(
            overworld.find_nearest_structure(game, "stronghold", search),
            Some(found.clone()),
            "an id without a namespace is minecraft's"
        );
        assert_eq!(
            overworld.find_nearest_structure(game, "#minecraft:eye_of_ender_located", search),
            Some(found.clone()),
            "a tag searches its members"
        );
        assert_eq!(
            overworld.find_nearest_structure(
                game,
                "minecraft:stronghold",
                StructureSearch::new([x, 64, z], 0)
            ),
            Some(found.clone()),
            "from the start itself"
        );
        for structure in ["minecraft:fortress", "minecraft:no_such_structure"] {
            assert_eq!(
                overworld.find_nearest_structure(game, structure, search),
                None,
                "{structure} does not generate here"
            );
        }
        for parameters in [
            StructureSearch::new([0, 64, 0], -1),
            StructureSearch::new([0, 64, 0], StructureSearch::MAX_RADIUS + 1),
            StructureSearch::new([0, 64, 0], i32::MAX),
            StructureSearch::new([i32::MAX, 64, 0], 100),
            StructureSearch::new([0, 64, i32::MIN], 100),
            StructureSearch::new([30_000_000, 64, 0], 0),
        ] {
            assert_eq!(
                overworld.find_nearest_structure(game, "minecraft:stronghold", parameters),
                None,
                "{parameters:?} is refused"
            );
        }
        assert!(
            overworld
                .find_nearest_structure(
                    game,
                    "minecraft:stronghold",
                    StructureSearch::new([29_999_999, i32::MIN, -30_000_000], 0)
                )
                .is_some(),
            "the world's edge and any height are searched"
        );
        assert_eq!(before, (game.world.chunks.len(), game.streaming.pending()));
        let stale = LevelRef::new(
            WorldEpoch::new(overworld.epoch().get() + 1),
            overworld.dimension(),
        );
        assert_eq!(
            stale.find_nearest_structure(game, "minecraft:stronghold", search),
            None
        );
    });
}

/// A village start's box is its pieces' union grown by 12 for its terrain adaptation, so
/// its corner is in the box and in no piece, and a piece's corner is in both.
#[test]
#[ignore = "daily"]
fn structures_at_names_the_starts_whose_box_holds_a_position() {
    use mod_api::StructureAt;

    with_game(|game| {
        let terrain = terrain_locator(game, 12345, "minecraft:overworld");
        game.end.set_locator(Some(terrain.clone()));
        let overworld = game.level("minecraft:overworld").unwrap();
        let village = "minecraft:village_plains";
        let found = overworld
            .find_nearest_structure(game, village, StructureSearch::new([0, 64, 0], 100))
            .expect("seed 12345 has a plains village");
        let home = (found.position[0] >> 4, found.position[2] >> 4);
        let start = terrain
            .starts_at(home.0, home.1)
            .into_iter()
            .find(|start| start.name == village)
            .expect("the located chunk owns the start");
        let in_piece = start.pieces[0].bounding_box().min;
        let in_box = start.bounding_box.min;
        assert!(
            !start
                .pieces
                .iter()
                .any(|p| p.bounding_box().is_inside(in_box)),
            "the box's corner is outside every piece"
        );
        let refer = |game: &mut crate::game::Game<'_>, pos: [i32; 3]| {
            let mut chunk = Chunk::empty(pos[0] >> 4, pos[2] >> 4);
            chunk.structure_refs = vec![(Arc::from(village), home)];
            game.world
                .chunks
                .insert((pos[0] >> 4, pos[2] >> 4), Arc::new(chunk));
        };
        let unloaded = [in_box[0], in_box[1], in_box[2]];
        assert_eq!(overworld.structures_at(game, unloaded), None);

        refer(game, in_piece);
        refer(game, in_box);
        assert_eq!(
            overworld.structures_at(game, in_piece),
            Some(vec![StructureAt::new(village.to_owned(), true, true)])
        );
        assert_eq!(
            overworld.structures_at(game, in_box),
            Some(vec![StructureAt::new(village.to_owned(), true, false)])
        );
        let above = [in_box[0], start.bounding_box.max[1] + 1, in_box[2]];
        assert_eq!(overworld.structures_at(game, above), Some(Vec::new()));
        let stale = LevelRef::new(
            WorldEpoch::new(overworld.epoch().get() + 1),
            overworld.dimension(),
        );
        assert_eq!(stale.structures_at(game, in_piece), None);

        // A reference to starts the generator doesn't hold: unknown, and nothing is built.
        let far = (home.0 + 4000, home.1);
        let mut chunk = Chunk::empty(in_box[0] >> 4, in_box[2] >> 4);
        chunk.structure_refs = vec![(Arc::from(village), far)];
        game.world
            .chunks
            .insert((in_box[0] >> 4, in_box[2] >> 4), Arc::new(chunk));
        assert!(terrain.cached_starts_at(far.0, far.1).is_none());
        assert_eq!(overworld.structures_at(game, in_box), None);
        assert!(
            terrain.cached_starts_at(far.0, far.1).is_none(),
            "the read built no start"
        );

        game.end.set_locator(None);
        assert_eq!(
            overworld.structures_at(game, in_piece),
            None,
            "references nothing locates are unknown"
        );
    });
}

#[test]
#[ignore = "daily"]
fn structure_starts_gives_the_starts_a_chunk_refers_to_with_their_pieces() {
    with_game(|game| {
        let terrain = terrain_locator(game, 12345, "minecraft:overworld");
        game.end.set_locator(Some(terrain.clone()));
        let overworld = game.level("minecraft:overworld").unwrap();
        let village = "minecraft:village_plains";
        let found = overworld
            .find_nearest_structure(game, village, StructureSearch::new([0, 64, 0], 100))
            .expect("seed 12345 has a plains village");
        let home = (found.position[0] >> 4, found.position[2] >> 4);
        let start = terrain
            .starts_at(home.0, home.1)
            .into_iter()
            .find(|start| start.name == village)
            .expect("the located chunk owns the start");
        let put = |game: &mut crate::game::Game<'_>, refs: Vec<(Arc<str>, (i32, i32))>| {
            let mut chunk = Chunk::empty(home.0 + 1, home.1);
            chunk.structure_refs = refs;
            game.world
                .chunks
                .insert((home.0 + 1, home.1), Arc::new(chunk));
        };
        let beside = [home.0 + 1, home.1];
        assert_eq!(overworld.structure_starts(game, beside), None, "not loaded");
        put(game, Vec::new());
        assert_eq!(overworld.structure_starts(game, beside), Some(Vec::new()));

        // A chunk beside the start's own gives the start, once, and the chunk that owns it.
        put(
            game,
            vec![(Arc::from(village), home), (Arc::from(village), home)],
        );
        let starts = overworld.structure_starts(game, beside).unwrap();
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0].structure, village);
        assert_eq!(starts[0].chunk, [home.0, home.1]);
        let saved: Vec<_> = start.pieces.iter().filter_map(|p| p.save()).collect();
        assert!(!saved.is_empty(), "a village's pieces are saved");
        assert_eq!(starts[0].pieces, saved);

        // A reference to another structure of that chunk is not this start.
        put(game, vec![(Arc::from("minecraft:mineshaft"), home)]);
        assert_eq!(overworld.structure_starts(game, beside), Some(Vec::new()));

        // Starts the generator doesn't hold are unknown, and nothing is built.
        let far = (home.0 + 4000, home.1);
        put(game, vec![(Arc::from(village), far)]);
        assert_eq!(overworld.structure_starts(game, beside), None);
        assert!(
            terrain.cached_starts_at(far.0, far.1).is_none(),
            "the read built no start"
        );
        let stale = LevelRef::new(
            WorldEpoch::new(overworld.epoch().get() + 1),
            overworld.dimension(),
        );
        assert_eq!(stale.structure_starts(game, beside), None);
    });
}

/// API results over original fixture worlds, compared with independently recorded vanilla calls.
#[test]
#[ignore = "daily"]
fn level_environment_reads_match_vanilla_vectors() {
    use serde_json::{Value, json};
    use std::collections::HashMap;

    let fixture = |name: &str, variable: &str| {
        let path = std::env::var_os(variable)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../tests/fixtures")
                    .join(name)
            });
        std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let inputs = fixture("level_environment_reads.jsonl", "HORIZON_LEVEL_READ_CASES");
    let expected = fixture(
        "level_environment_reads_expected.jsonl",
        "HORIZON_LEVEL_READ_EXPECTED",
    );
    assert!(inputs.len() >= 476);
    assert_eq!(inputs.len(), expected.len());
    let position =
        |value: &Value| std::array::from_fn::<_, 3, _>(|i| value[i].as_i64().unwrap() as i32);
    with_game(|game| {
        let mut generators = HashMap::new();
        for (input, expected) in inputs.iter().zip(&expected) {
            assert_eq!(input["name"], expected["name"]);
            let dimension = input["dimension"].as_str().unwrap_or("minecraft:overworld");
            let dim = Dim::from_id(dimension);
            if game.dim != dim {
                game.enter_level(dim).unwrap();
            }
            let kind = input["kind"].as_str().unwrap();
            match kind {
                "biome" => {
                    game.world.chunks.clear();
                    let ids = ["minecraft:plains", "minecraft:desert", "minecraft:forest"]
                        .map(|name| world_biomes!(game).id(name));
                    for column in input["loaded"].as_array().unwrap() {
                        let (cx, cz) = (
                            column[0].as_i64().unwrap() as i32,
                            column[1].as_i64().unwrap() as i32,
                        );
                        let mut chunk = Chunk::empty(cx, cz);
                        for y in 0..chunk.sections.len() as i32 * 4 {
                            for x in 0..4 {
                                for z in 0..4 {
                                    let qy = (chunk.min_y() >> 2) + y;
                                    let index = ((cx * 4 + x) * 31 + qy * 7 + (cz * 4 + z) * 17)
                                        .rem_euclid(3);
                                    chunk.set_biome_cell(x, y, z, ids[index as usize]);
                                }
                            }
                        }
                        game.world.chunks.insert((cx, cz), Arc::new(chunk));
                    }
                    game.streaming.biome_zoom =
                        horizon_core::biome::BiomeZoom::new(input["zoom_seed"].as_i64().unwrap());
                }
                "floor" => {
                    game.world.chunks.clear();
                    game.world
                        .chunks
                        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                    for (field, y) in [("here", 100), ("below", 99)] {
                        let state = game
                            .pack
                            .assets
                            .registry
                            .default_state(input[field].as_str().unwrap())
                            .unwrap();
                        game.world.set(8, y, 8, state).unwrap();
                    }
                }
                "sky" => {
                    game.world.day_time = input["time"].as_i64().unwrap();
                    let rain = input["rain"].as_f64().unwrap() as f32;
                    let thunder = input["thunder"].as_f64().unwrap() as f32;
                    game.world.weather.rain_level = (rain, rain);
                    game.world.weather.thunder_level = (thunder, thunder);
                }
                "search" => {
                    let seed = input["seed"].as_i64().unwrap();
                    let key = (dimension.to_owned(), seed);
                    let generator = generators
                        .entry(key)
                        .or_insert_with(|| terrain_locator(game, seed, dimension));
                    game.end.set_locator(Some(generator.clone()));
                }
                "logical_height" => {}
                other => panic!("unknown fixture {other}"),
            }
            let level = game.level(dimension).unwrap();
            let before = (game.world.chunks.len(), game.streaming.pending());
            let value = match kind {
                "biome" => json!(level.biome_at(game, position(&input["position"]))),
                "floor" => json!(level.block_floor_height(game, [8, 100, 8]).map(|height| {
                    if height == f64::NEG_INFINITY {
                        json!("-Infinity")
                    } else {
                        json!(height)
                    }
                })),
                "sky" => json!(level.get_sky_darken(game)),
                "logical_height" => json!(level.logical_height(game)),
                "search" => {
                    let parameters = BiomeSearch::new(
                        position(&input["position"]),
                        input["radius"].as_i64().unwrap() as i32,
                        input["horizontal"].as_i64().unwrap() as i32,
                        input["vertical"].as_i64().unwrap() as i32,
                    );
                    json!(
                        level
                            .find_closest_biome(
                                game,
                                input["selector"].as_str().unwrap(),
                                parameters
                            )
                            .map(|found| json!({"biome":found.biome,"position":found.position}))
                    )
                }
                _ => unreachable!(),
            };
            assert_eq!(
                json!({"name":input["name"],"value":value}),
                *expected,
                "{}",
                input["name"]
            );
            assert_eq!(
                before,
                (game.world.chunks.len(), game.streaming.pending()),
                "read queued or loaded a chunk: {}",
                input["name"]
            );
        }
    });
}

#[test]
fn chunk_sections_with_block_skips_empty_sections_and_returns_none_when_unloaded() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let mut resources = None;
    let mut game = crate::game::native_machines::tests::server_game(&mut resources);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let ore = game
        .pack
        .assets
        .registry
        .default_state("minecraft:diamond_ore")
        .unwrap();
    game.world.set(1, -48, 1, ore).unwrap();
    game.world.set(2, 20, 2, ore).unwrap();

    let level = <dyn mod_api::Host>::level(&game, "minecraft:overworld").unwrap();
    let loaded = level.chunk_ref(&game, [0, 0]).unwrap();
    let unloaded = level.chunk_ref(&game, [5, 5]).unwrap();
    let ore_key = mod_api::__private::block_key("minecraft:diamond_ore").unwrap();
    let gold_key = mod_api::__private::block_key("minecraft:gold_ore").unwrap();

    assert_eq!(
        loaded.sections_with_block(&game, ore_key),
        Some(vec![-3, 1])
    );
    assert_eq!(
        loaded.sections_with_block(&game, gold_key),
        Some(Vec::new())
    );
    assert_eq!(unloaded.sections_with_block(&game, ore_key), None);
}

#[test]
fn level_is_village_reads_occupied_poi_sections_without_loading_chunks() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let mut resources = None;
    let mut game = crate::game::native_machines::tests::server_game(&mut resources);
    for x in 0..=2 {
        for z in 0..=2 {
            game.world
                .chunks
                .insert((x, z), Arc::new(Chunk::empty(x, z)));
        }
    }
    let registry = &game.pack.assets.registry;
    let air = registry.default_state("minecraft:air").unwrap();
    let foot = registry.default_state("minecraft:white_bed").unwrap();
    let mut head_state = registry.state(foot).unwrap().clone();
    head_state.properties.insert("part".into(), "head".into());
    let head = registry.id(&head_state).unwrap();
    game.world.set(2, 64, 2, foot).unwrap();
    game.world.set(2, 64, 1, head).unwrap();

    let level = <dyn mod_api::Host>::level(&game, "minecraft:overworld").unwrap();
    let chunks_before = (game.world.chunks.len(), game.streaming.pending());

    // An unclaimed bed is not an occupied village POI.
    assert_eq!(level.is_village(&game, [2, 64, 1]), Ok(false));

    // Claim the bed with a living villager.
    let kind = game
        .res
        .mob_types()
        .get("minecraft:villager")
        .unwrap()
        .clone();
    let mut villager = horizon_client::mobs::Mob::new(
        1,
        kind,
        horizon_core::geometry::Vec3::new(3.5, 64.0, 2.5),
        0.0,
    );
    villager.extra.bed = Some([2, 64, 1]);
    game.mobs.push(villager);

    // Same section and neighboring sections (Chebyshev distance <= 1) answer true.
    assert_eq!(level.is_village(&game, [2, 64, 1]), Ok(true));
    assert_eq!(level.is_village(&game, [16, 64, 1]), Ok(true));
    assert_eq!(level.is_village(&game, [16, 80, 16]), Ok(true));
    // Two sections away answers false.
    assert_eq!(level.is_village(&game, [32, 64, 1]), Ok(false));

    // Querying an unloaded chunk or out-of-bounds y returns Unavailable without loading chunks.
    assert_eq!(
        level.is_village(&game, [80, 64, 80]),
        Err(mod_api::LevelReadError::Unavailable)
    );
    assert_eq!(
        level.is_village(&game, [2, 400, 1]),
        Err(mod_api::LevelReadError::Unavailable)
    );
    assert_eq!(
        (game.world.chunks.len(), game.streaming.pending()),
        chunks_before,
        "is_village must not load or queue chunks"
    );

    // Removing the claimed bed head ends the village claim immediately.
    game.world.set(2, 64, 1, air).unwrap();
    assert_eq!(level.is_village(&game, [2, 64, 1]), Ok(false));

    // Stale epoch, unopened dimension, and client execution role return typed errors.
    let stale = LevelRef::new(
        mod_api::WorldEpoch::new(level.epoch().get() + 1),
        mod_api::DimensionKey::OVERWORLD,
    );
    assert_eq!(
        stale.is_village(&game, [2, 64, 1]),
        Err(mod_api::LevelReadError::Stale)
    );
    let unopened = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
    assert_eq!(
        unopened.is_village(&game, [2, 64, 1]),
        Err(mod_api::LevelReadError::Stale)
    );
    game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
    assert_eq!(
        level.is_village(&game, [2, 64, 1]),
        Err(mod_api::LevelReadError::Unavailable)
    );
}
