use super::super::api_values::TryIntoApi;
use super::super::{Dim, native_entity_refs::tests::with_game};
use horizon_client::chunk::Chunk;
use horizon_core::geometry::Direction;
use horizon_core::position::BlockPos;
use mod_api::BlockUpdateFlags;
use mod_api::{ChunkRef, LevelRef, LightLayer, WorldEpoch};
use std::sync::{Arc, Mutex};

#[test]
#[ignore = "daily"]
fn client_host_map_reads_client_maps_and_palette() {
    use mod_api::prelude::ClientViewClientHost;
    super::super::native_entity_refs::tests::with_client_game(|game| {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Setup);
        let id = 12;
        assert_eq!(ClientViewClientHost::map_data(game, id), None);

        let mut map = crate::game::maps::MapData::fresh(0.0, 0.0, 0, "minecraft:overworld");
        map.locked = true;
        map.colors[3 + 4 * 128] = 34;
        game.maps.data.insert(id, map);

        let read = ClientViewClientHost::map_data(game, id).unwrap();
        assert_eq!((read.center, read.scale), ([0, 0], 0));
        assert_eq!(read.dimension, "minecraft:overworld");
        assert_eq!(
            (read.locked, read.tracking, read.unlimited),
            (true, true, false)
        );
        assert_eq!(read.colors.len(), 128 * 128);
        assert_eq!(read.colors[3 + 4 * 128], 34);
        assert_eq!(ClientViewClientHost::map_data(game, id + 1), None);

        let palette = ClientViewClientHost::map_palette(game);
        assert_eq!(palette.len(), 62);
        assert_eq!(
            (palette[0], palette[1], palette[34], palette[61]),
            (0, 0xFF7F_B238, 0xFF81_5631, 0xFF7F_A796)
        );
    });
}

#[test]
#[ignore = "daily"]
fn review_climate_literals() {
    with_game(|game| {
        let level = game.level("minecraft:overworld").unwrap();
        for (name, temperature, downfall, precipitation, frozen) in [
            ("plains", 0.8, 0.4, true, false),
            ("desert", 2.0, 0.0, false, false),
            ("snowy_plains", 0.0, 0.5, true, false),
            ("ocean", 0.5, 0.5, true, false),
            ("frozen_ocean", 0.0, 0.5, true, true),
        ] {
            let actual = game
                .level_biome_properties(level, &format!("minecraft:{name}"))
                .unwrap();
            assert_eq!(
                actual,
                mod_api::BiomeProperties {
                    temperature,
                    downfall,
                    has_precipitation: precipitation,
                    frozen
                },
                "{name}"
            );
        }
        for id in ["minecraft:no_such_biome", "", "!malformed::id"] {
            assert_eq!(game.level_biome_properties(level, id), None);
        }
        let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        assert_eq!(game.level_biome_properties(stale, "minecraft:plains"), None);
    });
}

#[test]
#[ignore = "daily"]
fn a_level_with_its_own_clock_counts_apart_from_the_overworlds() {
    with_game(|game| {
        game.world.day_time = 100;
        game.enter_level(Dim::End).unwrap();
        assert_eq!(game.active_clock(), "minecraft:the_end");
        assert_eq!(game.world.day_time, 0, "the End's clock has its own total");
        game.world.day_time = 50;
        assert_eq!(game.command_clock_time("minecraft:overworld"), 100);
        game.enter_level(Dim::Nether).unwrap();
        assert_eq!(
            game.world.day_time, 100,
            "a level without a clock follows the Overworld's"
        );
        assert_eq!(game.command_clock_time("minecraft:the_end"), 50);
        game.enter_level(Dim::Overworld).unwrap();
        assert_eq!(game.world.day_time, 100);
    });
}

#[test]
fn biome_search_budget_bounds_columns_and_heights_before_sampling() {
    use mod_api::BiomeSearch;
    let allowed = |radius, horizontal, vertical, height| {
        super::biome_search_within_budget(
            BiomeSearch::new([i32::MIN, i32::MAX, i32::MAX], radius, horizontal, vertical),
            height,
        )
    };
    assert!(allowed(0, 1, i32::MAX, 384));
    assert!(allowed(i32::MAX, i32::MAX, i32::MAX, 384));
    assert!(allowed(127, 1, i32::MAX, 256));
    assert!(!allowed(128, 1, i32::MAX, 256));
    assert!(allowed(15, 1, 4, 256));
    assert!(!allowed(16, 1, 4, 256));
    assert!(!allowed(i32::MAX, 1, 1, i32::MAX));
    for (radius, horizontal, vertical, height) in [
        (-1, 1, 1, 384),
        (0, 0, 1, 384),
        (0, -1, 1, 384),
        (0, 1, 0, 384),
        (0, 1, -1, 384),
        (0, 1, 1, 0),
    ] {
        assert!(!allowed(radius, horizontal, vertical, height));
    }
}

/// A logical server with its worker queue running rather than the
/// title-screen streamer's paused placeholder.
fn with_chunk_streaming(test: impl FnOnce(&mut super::Game<'_>)) {
    with_game(|game| {
        game.options.headless = true;
        game.streaming.paused = false;
        game.streaming.mesh = false;
        game.streaming.radius = 0;
        test(game);
    });
}

#[test]
#[ignore = "daily"]
fn block_transform_preview_preserves_state_and_marks_simulation() {
    use super::super::native_guest_turn_tests::with_guests;
    use horizon_client::items::ItemStack;
    use mod_api::{BlockHit, BlockToolModificationEvent, Flow, Hand, Host};

    struct Observer(Arc<Mutex<Vec<bool>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Observer {
        fn block_tool_modification(
            &self,
            _: &dyn Host,
            event: &mut BlockToolModificationEvent<'_>,
        ) -> Flow {
            self.0.lock().unwrap().push(event.tool.simulated);
            Flow::Continue
        }
    }
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "preview_test",
        Box::new(Observer(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let pos = [0, 64, 0];
            let log = game
                .pack
                .assets
                .registry
                .default_state("minecraft:oak_log")
                .unwrap();
            game.world.set(pos[0], pos[1], pos[2], log).unwrap();
            let tool = ItemStack::new("minecraft:iron_axe", 1);
            {
                let value = Some(tool.clone());
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update(0, |g| g.inventory[0] = value);
            }
            let player = game.player(12).unwrap();
            let level = game.level(game.dim.id()).unwrap();
            let hit = BlockHit::new([0.5, 65.0, 0.5], [0, 1, 0], false);
            let preview = level
                .block_transform(
                    game,
                    player,
                    Hand::Main,
                    &tool.try_into_api().unwrap(),
                    pos,
                    hit,
                )
                .unwrap();
            let stripped = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stripped_oak_log")
                .unwrap();
            assert_eq!(preview.state, stripped.try_into_api().unwrap());
            assert_eq!(preview.durability, 1);
            assert_eq!(game.world.block(pos[0], pos[1], pos[2]), log);
            assert_eq!(
                game.lan.as_ref().unwrap().hub.guests[0].inventory[0],
                Some(tool.clone())
            );
            assert!(
                level
                    .block_transform(
                        game,
                        player,
                        Hand::Main,
                        &tool.try_into_api().unwrap(),
                        [16, 64, 0],
                        hit
                    )
                    .is_none()
            );
            game.as_guest(12, |game| {
                let hit = super::super::Hit {
                    pos,
                    face: hit.face,
                    point: hit.point,
                    inside: hit.inside,
                };
                assert!(game.use_block_transformer(&tool, &hit).unwrap());
            })
            .unwrap();
            assert_eq!(game.world.block(pos[0], pos[1], pos[2]), stripped);
            assert_eq!(
                game.lan.as_ref().unwrap().hub.guests[0].inventory[0]
                    .as_ref()
                    .unwrap()
                    .damage,
                1
            );
        })
    });
    assert_eq!(*heard.lock().unwrap(), vec![true, false]);
}

#[test]
#[ignore = "daily"]
fn shared_level_signal_dispatches_and_clamps_part_output() {
    use mod_api::Host;

    mod_platform::__private::part_tests::signal_game_thread();
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let y = game.world.bottom_y() + 1;
        let glass = game
            .pack
            .assets
            .registry
            .default_state("minecraft:glass")
            .unwrap();
        game.world.set(1, y, 1, glass).unwrap();
        let level = game.level(game.dim.id()).unwrap();
        let host: &dyn Host = game;
        assert_eq!(level.signal(host, [1, y, 1], Direction::East), Some(15));
        assert_eq!(
            level.direct_signal(host, [1, y, 1], Direction::East),
            Some(0)
        );
    });
}

#[test]
#[ignore = "daily"]
fn shared_level_signal_reads_live_comparator_and_refuses_other_levels() {
    use mod_api::Host;

    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let y = game.world.bottom_y() + 1;
        let registry = &game.pack.assets.registry;
        let redstone = registry.default_state("minecraft:redstone_block").unwrap();
        game.world.set(1, y, 1, redstone).unwrap();
        let comparator = registry.default_state("minecraft:comparator").unwrap();
        let mut comparator_state = registry.state(comparator).unwrap().clone();
        comparator_state
            .properties
            .insert("powered".into(), "true".into());
        comparator_state
            .properties
            .insert("facing".into(), "east".into());
        let comparator = registry.resolve(&comparator_state).unwrap();
        game.world.set(4, y, 4, comparator).unwrap();
        game.block_ticks
            .comparator_outputs
            .insert(BlockPos::new(4, y, 4), 9);
        let level = game.level(game.dim.id()).unwrap();
        let host: &dyn Host = game;
        assert_eq!(level.signal(host, [1, y, 1], Direction::East), Some(15));
        assert_eq!(level.best_neighbor_signal(host, [2, y, 1]), Some(15));
        assert!(level.has_neighbor_signal(host, [2, y, 1]));
        assert_eq!(level.signal(host, [4, y, 4], Direction::East), Some(9));
        let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        let other = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
        for unavailable in [stale, other] {
            assert_eq!(unavailable.signal(host, [1, y, 1], Direction::East), None);
            assert!(!unavailable.has_neighbor_signal(host, [2, y, 1]));
        }
    });
}

#[test]
#[ignore = "daily"]
fn respawn_data_maps_and_ticks_write_through_the_handle_and_refuse_others() {
    with_game(|game| {
        let level = game.level("minecraft:overworld").unwrap();
        let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        let nether = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);

        // RespawnData.of: the yaw wraps to -180..180 and the pitch clamps to -90..90.
        assert!(level.set_respawn_data(game, [10, 70, -4], 270.0, 120.0));
        let data = level.respawn_data(game).unwrap();
        assert_eq!(data.pos, [10, 70, -4]);
        assert_eq!((data.yaw, data.pitch), (-90.0, 90.0));
        assert_eq!(
            game.level.world_spawn,
            Some([10, 70, -4]),
            "level.dat's spawn"
        );
        assert!(
            !nether.set_respawn_data(game, [0, 64, 0], 0.0, 0.0),
            "Overworld only"
        );
        assert!(!level.set_respawn_data(game, [0, 64, 0], f32::NAN, 0.0));
        assert!(!level.set_respawn_data(game, [30_000_001, 64, 0], 0.0, 0.0));
        assert!(!stale.set_respawn_data(game, [0, 64, 0], 0.0, 0.0));
        assert_eq!(stale.respawn_data(game), None);
        assert_eq!(
            level.respawn_data(game).unwrap().pos,
            [10, 70, -4],
            "refusals change nothing"
        );

        // A map repainted through the handle reads back and is marked to save and redraw.
        let fresh = crate::game::maps::MapData::fresh(0.0, 0.0, 0, "minecraft:overworld");
        let id = game.new_map_id(fresh);
        let mut colors = level.map_data(game, id).unwrap().colors;
        assert_eq!(colors.len(), 128 * 128);
        colors[5 + 2 * 128] = 34;
        assert!(level.set_map_data(game, id, &colors));
        assert!(
            !level.set_map_data(game, id, &colors),
            "nothing left to change"
        );
        assert!(!level.set_map_data(game, id, &colors[..10]));
        let read = level.map_data(game, id).unwrap();
        assert_eq!(read.colors[5 + 2 * 128], 34);
        assert_eq!((read.center, read.scale), ([0, 0], 0));
        assert_eq!(stale.map_data(game, id), None);
        assert!(!stale.set_map_data(game, id, &colors));
        assert_eq!(level.map_data(game, i32::MAX), None, "a map nothing made");

        // The locked flag changes alone: the pixels stay; refusals change nothing.
        assert!(level.set_map_locked(game, id, true));
        assert!(
            level.set_map_locked(game, id, true),
            "already locked is still true"
        );
        let locked = level.map_data(game, id).unwrap();
        assert_eq!((locked.locked, locked.colors[5 + 2 * 128]), (true, 34));
        assert!(!stale.set_map_locked(game, id, false));
        assert!(
            !level.set_map_locked(game, i32::MAX, false),
            "a map nothing made"
        );
        assert!(level.map_data(game, id).unwrap().locked);
        // A new map keeps the centre, scale and colours it is given, in the level's dimension.
        let mut painted = vec![0u8; 128 * 128];
        painted[7 + 3 * 128] = 52;
        let made = level.new_map(game, [64, -64], 2, &painted).unwrap();
        assert_ne!(made, id);
        let new = level.map_data(game, made).unwrap();
        assert_eq!(new.center, [64, -64]);
        assert_eq!(
            (new.scale, new.dimension.as_str()),
            (2, "minecraft:overworld")
        );
        assert_eq!((new.colors[7 + 3 * 128], new.locked), (52, false));
        assert_eq!(
            level.new_map(game, [0, 0], 5, &painted),
            None,
            "scale over 4"
        );
        assert_eq!(level.new_map(game, [0, 0], 0, &painted[..10]), None);
        assert_eq!(stale.new_map(game, [0, 0], 0, &painted), None);

        // Ticks run only in the level in place, at a loaded position inside its height.
        let height = level.height(game).unwrap();
        assert!(!level.block_tick(game, [0, height.0, 0]));
        assert!(!level.block_random_tick(game, [0, height.0, 0]));
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        assert!(level.block_tick(game, [0, height.0, 0]));
        assert!(level.block_random_tick(game, [0, height.0, 0]));
        assert!(
            !level.block_tick(game, [0, height.0 - 1, 0]),
            "below the world"
        );
        assert!(
            !level.block_random_tick(game, [1_000_000, 64, 1_000_000]),
            "unloaded"
        );
        assert!(!stale.block_tick(game, [0, height.0, 0]));
        assert!(
            !nether.block_random_tick(game, [0, height.0, 0]),
            "a level not in place"
        );
        assert_eq!(stale.can_see_sky(game, [0, height.0, 0]), None);
        assert_eq!(stale.line_of_sight(game, [0.5; 3], [4.5, 0.5, 0.5]), None);
        assert_eq!(stale.lightning_target(game, [0, 64, 0]), None);
        assert_eq!(nether.lightning_target(game, [0, 64, 0]), None);
    });
}

#[test]
#[ignore = "daily"]
fn loaded_chunks_lists_the_level_in_order_without_loading() {
    with_game(|game| {
        let level = game.level("minecraft:overworld").unwrap();
        let before = level.loaded_chunks(game).unwrap().len();
        for pos in [(2, -1), (0, 5), (0, -3)] {
            game.world
                .chunks
                .insert(pos, Arc::new(Chunk::empty(pos.0, pos.1)));
        }
        let chunks = level.loaded_chunks(game).unwrap();
        assert_eq!(chunks.len(), before + 3);
        let positions: Vec<[i32; 2]> = chunks.iter().map(|chunk| chunk.pos()).collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] <= pair[1]),
            "ordered"
        );
        assert!(positions.contains(&[0, -3]) && positions.contains(&[2, -1]));
        let nether = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
        assert_eq!(nether.loaded_chunks(game), None, "not opened yet");
    });
}

#[test]
#[ignore = "daily"]
fn bounds_reads_follow_the_level_without_loading_chunks() {
    with_game(|game| {
        let level = game.level("minecraft:overworld").unwrap();
        let nether = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
        assert_eq!(level.in_world_bounds(game, [0, 64, 0]), Some(true));
        assert_eq!(level.in_world_bounds(game, [0, -65, 0]), Some(false));
        assert_eq!(level.in_world_bounds(game, [0, 320, 0]), Some(false));
        assert_eq!(
            level.in_world_bounds(game, [30_000_000, 64, 0]),
            Some(false)
        );
        assert_eq!(level.in_world_bounds(game, [0, i32::MAX, 0]), Some(false));
        assert_eq!(level.in_spawnable_bounds(game, [0, 320, 0]), Some(true));
        assert_eq!(
            level.in_spawnable_bounds(game, [29_999_999, 19_999_999, -30_000_000]),
            Some(true)
        );
        assert_eq!(
            level.in_spawnable_bounds(game, [0, 20_000_000, 0]),
            Some(false)
        );
        assert_eq!(
            nether.in_world_bounds(game, [0, 64, 0]),
            None,
            "not opened yet"
        );
    });
}

#[test]
#[ignore = "daily"]
fn world_border_reads_refuse_stale_and_unopened_levels() {
    with_game(|game| {
        let level = game.level("minecraft:overworld").unwrap();
        game.border.set_center([12.0, -8.0]);
        game.border.set_size(40.0);
        assert_eq!(level.world_border(game), Some([-8.0, -28.0, 32.0, 12.0]));
        let stale_epoch = WorldEpoch::new(level.epoch().get() + 1);
        let stale = LevelRef::new(stale_epoch, level.dimension());
        assert_eq!(stale.world_border(game), None);
        assert_eq!(stale.world_border_damage(game), None);
        assert_eq!(stale.world_border_warning(game), None);
        let unopened = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
        assert_eq!(unopened.world_border(game), None);
        assert_eq!(unopened.world_border_damage(game), None);
        assert_eq!(unopened.world_border_warning(game), None);
        game.border.set_center([0.0, 0.0]);
        assert_eq!(level.world_border(game), Some([-20.0, -20.0, 20.0, 20.0]));
    });
}

#[test]
#[ignore = "daily"]
fn height_reads_server_levels_and_the_joined_client_level() {
    use super::super::execution_role::ExecutionRole;
    use horizon_client::chunk::LevelShape;
    use horizon_protocol::connection::Pipe;
    use mod_api::Host;

    with_game(|game| {
        let overworld = game.level("minecraft:overworld").unwrap();
        let nether = LevelRef::new(overworld.epoch(), mod_api::DimensionKey::NETHER);
        assert_eq!(overworld.height(game), Some((-64, 384)));
        assert_eq!(nether.height(game), None, "not opened yet");
        game.enter_level(Dim::Nether).unwrap();
        assert_eq!(nether.height(game), Some((0, 256)));
        assert_eq!(overworld.height(game), Some((-64, 384)), "parked level");
        game.enter_level(Dim::Overworld).unwrap();

        game.options.execution_role = ExecutionRole::Client;
        game.options.dedicated = None;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "HeightReadTest").unwrap();
        assert!(game.level("minecraft:overworld").is_none());
        assert_eq!(overworld.height(game), None, "not logged in");
        game.remote.as_mut().unwrap().logged_in = true;
        game.world.shape = LevelShape::new(-128, 512, 512, true, false).unwrap();
        let level = game.level("minecraft:overworld").unwrap();
        let host: &dyn Host = game;
        assert_eq!(level.height(host), Some((-128, 512)), "client's own shape");
        assert_eq!(
            nether.height(host),
            None,
            "parked server level is not visible"
        );
        assert!(host.level("minecraft:the_nether").is_none());
        let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        assert_eq!(stale.height(host), None);
        game.remote.as_mut().unwrap().logged_in = false;
        assert_eq!(level.height(game), None, "logged out");
    });
}

#[test]
#[ignore = "daily"]
fn block_state_reads_stored_ids_and_refuses_unloaded_positions() {
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level(game.dim.id()).unwrap();
        let bottom = game.world.bottom_y();
        let top = game.world.top_y();
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let stairs = registry.default_state("minecraft:oak_stairs").unwrap();
        let air = registry.default_state("minecraft:air").unwrap();
        for (pos, expected) in [([0, bottom, 0], stone), ([15, top - 1, 15], stairs)] {
            game.world.set(pos[0], pos[1], pos[2], expected).unwrap();
            assert_eq!(
                level.block_state(game, pos),
                Some(expected.try_into_api().unwrap())
            );
        }
        assert_eq!(
            level.block_state(game, [1, bottom, 1]),
            Some(air.try_into_api().unwrap())
        );
        assert_eq!(level.block_state(game, [16, bottom, 0]), None);
        assert_eq!(level.block_state(game, [0, bottom - 1, 0]), None);
        assert_eq!(level.block_state(game, [0, top, 0]), None);
    });
}

/// `FlowingFluid.getFlow`: water one level below a source beside it flows away from the
/// source, normalized; so does the source, toward it; a source with only air on stone
/// around it, and air, have none.
#[test]
#[ignore = "daily"]
fn fluid_flow_reads_the_current_that_pushes_entities() {
    use mod_api::Vec3;

    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level(game.dim.id()).unwrap();
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let water = registry.default_state("minecraft:water").unwrap();
        let mut state = registry.state(water).unwrap().clone();
        state.properties.insert("level".into(), "1".into());
        let flowing = registry.resolve(&state).unwrap();
        let y = game.world.bottom_y() + 1;
        for x in 0..16 {
            for z in 0..16 {
                game.world.set(x, y - 1, z, stone).unwrap();
            }
        }
        game.world.set(1, y, 1, water).unwrap();
        game.world.set(2, y, 1, flowing).unwrap();
        game.world.set(8, y, 8, water).unwrap();
        let east = Some(Vec3::new(1.0, 0.0, 0.0));
        assert_eq!(level.fluid_flow(game, [2, y, 1]), east);
        assert_eq!(level.fluid_flow(game, [1, y, 1]), east);
        assert_eq!(level.fluid_flow(game, [8, y, 8]), Some(Vec3::ZERO));
        assert_eq!(level.fluid_flow(game, [5, y, 5]), Some(Vec3::ZERO));
        assert_eq!(level.fluid_flow(game, [16, y, 0]), None);
    });
}

/// `can_see_sky_from_below_water` is the spawn rules' scan down from sea level: kelp stops
/// it, a bubble column (`liquid()`) and water don't, and the block at the position itself
/// isn't scanned; at and above sea level it is `can_see_sky`. A position that isn't loaded
/// and a stale handle read None.
#[test]
#[ignore = "daily"]
fn the_sky_from_below_water_stops_at_kelp_and_not_at_a_bubble_column() {
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level(game.dim.id()).unwrap();
        let sea = level.sea_level(game).unwrap();
        let registry = &game.pack.assets.registry;
        let water = registry.default_state("minecraft:water").unwrap();
        let kelp = registry.default_state("minecraft:kelp").unwrap();
        let column = registry.default_state("minecraft:bubble_column").unwrap();
        for x in 0..3 {
            for y in sea - 12..sea {
                game.world.set(x, y, 0, water).unwrap();
            }
        }
        game.world.set(0, sea - 8, 0, kelp).unwrap();
        game.world.set(1, sea - 8, 0, column).unwrap();
        assert_eq!(level.can_see_sky(game, [0, sea, 0]), Some(true));
        let below = |x, y| level.can_see_sky_from_below_water(game, [x, y, 0]);
        assert_eq!(below(0, sea - 12), Some(false), "kelp stops the scan");
        assert_eq!(
            below(1, sea - 12),
            Some(true),
            "a bubble column is liquid()"
        );
        assert_eq!(below(2, sea - 12), Some(true), "open water");
        assert_eq!(below(0, sea - 8), Some(true), "the kelp's own position");
        assert_eq!(below(0, sea + 4), Some(true), "above sea level");
        assert_eq!(below(1_000_000, sea - 12), None, "not loaded");
        let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        assert_eq!(
            stale.can_see_sky_from_below_water(game, [2, sea - 12, 0]),
            None
        );
    });
}

/// A stone floor under chunk (0, 0) at `y - 1` and the standing level `y` returned, with
/// `fluids` placed `dy` blocks above it: each a block id and its `level` property (0 is a
/// source).
fn pool(game: &mut super::super::Game<'_>, fluids: &[([i32; 3], &str, &str)]) -> i32 {
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let registry = &game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    let y = game.world.bottom_y() + 1;
    for x in 0..16 {
        for z in 0..16 {
            game.world.set(x, y - 1, z, stone).unwrap();
        }
    }
    for &([x, dy, z], name, level) in fluids {
        let mut state = registry
            .state(registry.default_state(name).unwrap())
            .unwrap()
            .clone();
        state.properties.insert("level".into(), level.into());
        game.world
            .set(x, y + dy, z, registry.resolve(&state).unwrap())
            .unwrap();
    }
    y
}

/// Vanilla's fluid facts at a position, each against a value worked out by hand: water's 5
/// and lava's 30 ticks (10 where lava flows fast), an empty fluid's 0, a source 8/9 high
/// under air and a full block under water, flowing water of level 5 a third high, the
/// camera's full block under a sturdy ceiling, and what water and lava replace.
#[test]
#[ignore = "daily"]
fn fluid_queries_answer_vanilla_values_at_a_position() {
    use mod_api::{Direction, Host};

    with_game(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let y = pool(
            game,
            &[
                ([1, 0, 1], "minecraft:water", "0"),
                ([1, 0, 4], "minecraft:water", "0"),
                ([1, 1, 4], "minecraft:water", "0"),
                ([1, 0, 7], "minecraft:water", "5"),
                ([1, 0, 10], "minecraft:lava", "0"),
                ([1, 0, 12], "minecraft:lava", "5"),
            ],
        );
        let stone = game.pack.assets.registry.default_state("minecraft:stone");
        game.world.set(1, y + 1, 1, stone.unwrap()).unwrap();
        let (water, flowing_water, lava, flowing_lava, empty) = {
            let host: &dyn Host = game;
            let key = |id| host.fluid_key(id).unwrap();
            (
                key("minecraft:water"),
                key("minecraft:flowing_water"),
                key("minecraft:lava"),
                key("minecraft:flowing_lava"),
                key("minecraft:empty"),
            )
        };
        let tank_only = game.fluid_key("horizon:definition_test").unwrap();
        let host: &dyn Host = game;
        let at = |x, y, z| [x, y, z];

        // `Fluid.getTickDelay`: water 5 and lava 30 in the Overworld, a flowing form as its source.
        for (fluid, delay) in [
            (water, 5),
            (flowing_water, 5),
            (lava, 30),
            (flowing_lava, 30),
            (empty, 0),
        ] {
            assert_eq!(
                level.fluid_tick_delay(host, fluid, at(1, y, 1)),
                Some(delay)
            );
        }
        assert_eq!(level.fluid_tick_delay(host, tank_only, at(1, y, 1)), None);
        assert_eq!(level.fluid_tick_delay(host, water, at(16, y, 0)), None);
        let height = level.height(host).unwrap();
        assert_eq!(
            level.fluid_tick_delay(host, water, at(1, height.0, 1)),
            Some(5)
        );
        assert_eq!(
            level.fluid_tick_delay(host, water, at(1, height.0 - 1, 1)),
            None
        );

        // The surface: 8/9 under air, a full block under the same fluid, `amount / 9` flowing.
        let ninth = |n: f32| n / 9.0;
        assert_eq!(level.fluid_height(host, at(1, y, 4)), Some(1.0));
        assert_eq!(level.fluid_height(host, at(1, y + 1, 4)), Some(ninth(8.0)));
        assert_eq!(level.fluid_height(host, at(1, y, 7)), Some(ninth(3.0)));
        assert_eq!(level.fluid_height(host, at(1, y, 9)), Some(0.0));
        assert_eq!(level.fluid_height(host, at(16, y, 0)), None);
        // The camera sees a source under a sturdy block as full, and nothing else differently.
        assert_eq!(level.fluid_height_for_camera(host, at(1, y, 1)), Some(1.0));
        assert_eq!(level.fluid_height(host, at(1, y, 1)), Some(ninth(8.0)));
        assert_eq!(
            level.fluid_height_for_camera(host, at(1, y + 1, 4)),
            Some(ninth(8.0))
        );
        assert_eq!(
            level.fluid_height_for_camera(host, at(1, y, 7)),
            Some(ninth(3.0))
        );

        // Water gives way to lava flowing down only, lava to water from 4/9 of a block high.
        let replaced = |fluid, x, z, direction| {
            level.fluid_can_be_replaced_with(host, at(x, y, z), fluid, direction)
        };
        assert_eq!(replaced(lava, 1, 1, Direction::Down), Some(true));
        assert_eq!(replaced(lava, 1, 1, Direction::East), Some(false));
        assert_eq!(replaced(water, 1, 1, Direction::Down), Some(false));
        assert_eq!(replaced(flowing_water, 1, 10, Direction::East), Some(true));
        assert_eq!(replaced(flowing_water, 1, 12, Direction::East), Some(false));
        assert_eq!(replaced(lava, 1, 10, Direction::East), Some(false));
        assert_eq!(replaced(water, 1, 9, Direction::Up), Some(true));
        assert_eq!(replaced(tank_only, 1, 9, Direction::Up), Some(false));
        assert_eq!(
            level.fluid_can_be_replaced_with(host, at(16, y, 0), water, Direction::Down),
            None
        );
    });
}

/// Lava flows fast in the Nether: the delay follows the level's own dimension.
#[test]
#[ignore = "daily"]
fn lava_ticks_every_ten_in_a_fast_lava_level() {
    use mod_api::Host;

    with_game(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let y = pool(game, &[]);
        game.world.fast_lava = true;
        let host: &dyn Host = game;
        let delay = |id| level.fluid_tick_delay(host, host.fluid_key(id).unwrap(), [1, y, 1]);
        assert_eq!(delay("minecraft:lava"), Some(10));
        assert_eq!(delay("minecraft:flowing_lava"), Some(10));
        assert_eq!(delay("minecraft:water"), Some(5));
    });
}

#[test]
#[ignore = "daily"]
fn scheduled_ticks_keep_the_first_deadline_and_run_the_matching_type() {
    use horizon_core::position::ChunkPos;

    with_game(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let y = pool(game, &[([8, 0, 8], "minecraft:water", "0")]);
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        let registry = &game.pack.assets.registry;
        let off = registry.default_state("minecraft:redstone_lamp").unwrap();
        let mut lit = registry.state(off).unwrap().clone();
        lit.properties.insert("lit".into(), "true".into());
        let on = registry.resolve(&lit).unwrap();
        game.world.set(3, y, 3, on).unwrap();

        let lamp = game.block_key("minecraft:redstone_lamp").unwrap();
        let stone = game.block_key("minecraft:stone").unwrap();
        let water = game.fluid_key("minecraft:water").unwrap();
        let flowing = game.fluid_key("minecraft:flowing_water").unwrap();
        game.world.game_time = 100;
        assert!(level.schedule_block_tick(game, [3, y, 3], stone, 0));
        assert!(level.schedule_block_tick(game, [3, y, 3], lamp, 3));
        assert!(level.schedule_block_tick(game, [3, y, 3], lamp, 0));
        assert!(level.schedule_fluid_tick(game, [8, y, 8], water, 5));
        assert!(level.schedule_fluid_tick(game, [8, y, 8], flowing, 0));

        // Let the fixture's single chunk tick without a player or ticket radius.
        let step = |game: &mut super::super::Game<'_>, time| {
            game.world.game_time = time;
            game.with_level(|b, world, ticks| {
                ticks.begin_handling_tick();
                for fluids in [false, true] {
                    let queue = if fluids {
                        &mut ticks.fluids
                    } else {
                        &mut ticks.blocks
                    };
                    queue.begin_tick(time, 65536, |_| true).unwrap();
                    while b.scheduled_step(world, ticks, fluids) {}
                    b.scheduled_finish(ticks, fluids);
                }
                ticks.end_handling_tick();
            });
        };
        step(game, 102);
        assert_eq!(game.world.block(3, y, 3), on);
        step(game, 103);
        assert_eq!(game.world.block(3, y, 3), off);
        step(game, 104);
        assert_eq!(level.fluid_state(game, [9, y, 8]).unwrap().amount, 0);
        step(game, 105);
        assert_eq!(level.fluid_state(game, [9, y, 8]).unwrap().amount, 7);
    });
}

#[test]
#[ignore = "daily"]
fn scheduled_ticks_publish_only_on_root_commit() {
    use horizon_core::position::ChunkPos;

    with_game(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let pos = [8, pool(game, &[]), 8];
        let chunk = ChunkPos::new(0, 0);
        game.block_ticks.add_empty_chunk(chunk).unwrap();
        let block = game.block_key("minecraft:sand").unwrap();
        let water = game.fluid_key("minecraft:water").unwrap();
        let queued = |game: &super::super::Game<'_>| {
            [&game.block_ticks.blocks, &game.block_ticks.fluids].map(|ticks| {
                ticks
                    .chunk(chunk)
                    .unwrap()
                    .pack(game.world.game_time)
                    .first()
                    .map(|tick| tick.delay)
            })
        };
        for commit in [false, true] {
            let outer = game.transaction_open();
            let inner = game.transaction_open();
            assert!(level.schedule_block_tick(game, pos, block, 2));
            assert!(level.schedule_fluid_tick(game, pos, water, 5));
            game.transaction_close(&inner, true);
            assert_eq!(queued(game), [None, None]);
            game.transaction_close(&outer, commit);
            if commit {
                assert_eq!(queued(game), [Some(2), Some(5)]);
            } else {
                assert_eq!(queued(game), [None, None]);
            }
        }
    });
}

#[test]
#[ignore = "daily"]
fn scheduled_ticks_refuse_unavailable_targets_without_loading_chunks() {
    use horizon_core::position::ChunkPos;

    with_game(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        let nether = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
        let y = pool(game, &[]);
        let here = [8, y, 8];
        let block = game.block_key("minecraft:sand").unwrap();
        let water = game.fluid_key("minecraft:water").unwrap();
        let tank = game.fluid_key("horizon:definition_test").unwrap();
        let refused = |game: &mut super::super::Game<'_>, target: LevelRef, pos| {
            assert!(!target.schedule_block_tick(game, pos, block, 1));
            assert!(!target.schedule_fluid_tick(game, pos, water, 1));
        };
        refused(game, level, here); // Loaded, but its queues are unavailable.
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        refused(game, stale, here);
        refused(game, nether, here);
        refused(game, level, [8, y - 2, 8]);
        refused(game, level, [1_000_000, y, 1_000_000]);
        assert!(!level.schedule_fluid_tick(game, here, tank, 1));
        assert!(!game.world.loaded(1_000_000, 1_000_000));
        assert_eq!(game.block_ticks.blocks.count(), 0);
        assert_eq!(game.block_ticks.fluids.count(), 0);
    });
}

/// An explicit fluid tick runs the flow step: a water source on a floor fills its four
/// neighbours with flowing water of level 1 (amount 7), once; an empty cell, an unloaded
/// column, a position below the world, a stale handle and a level not in place do nothing.
#[test]
#[ignore = "daily"]
fn an_explicit_fluid_tick_spreads_a_source_and_refuses_other_positions() {
    with_game(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        let nether = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
        let y = pool(game, &[([8, 0, 8], "minecraft:water", "0")]);
        let amounts = |game: &mut super::super::Game<'_>| {
            [[9, 8], [7, 8], [8, 9], [8, 7], [8, 8]]
                .map(|[x, z]| level.fluid_state(game, [x, y, z]).map(|f| f.amount))
        };
        assert_eq!(amounts(game), [Some(0), Some(0), Some(0), Some(0), Some(8)]);
        assert!(level.fluid_tick(game, [8, y, 8]));
        assert_eq!(amounts(game), [Some(7), Some(7), Some(7), Some(7), Some(8)]);
        let flowing = level.fluid_state(game, [9, y, 8]).unwrap();
        assert!(!flowing.is_source() && !flowing.falling);

        // Ticking the empty fluid is allowed and changes nothing.
        assert!(level.fluid_tick(game, [3, y, 3]));
        assert_eq!(
            level.fluid_state(game, [3, y, 3]).map(|f| f.amount),
            Some(0)
        );
        assert!(
            !level.fluid_tick(game, [1_000_000, y, 1_000_000]),
            "unloaded"
        );
        let below = game.world.bottom_y() - 1;
        assert!(!level.fluid_tick(game, [8, below, 8]), "below the world");
        assert!(!stale.fluid_tick(game, [8, y, 8]));
        assert!(!nether.fluid_tick(game, [8, y, 8]), "a level not in place");
    });
}

#[test]
#[ignore = "daily"]
fn forced_chunks_set_clear_and_query_like_forceload() {
    with_chunk_streaming(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let far = game.level_chunk_ref(level, [40, -7]).unwrap();
        let near = game.level_chunk_ref(level, [-3, 2]).unwrap();
        assert_eq!(game.chunk_forced(far), Some(false));
        assert_eq!(game.level_forced_chunks(level), Some(vec![]));
        // A synchronous load leaves existing columns for the normal owner
        // update to save and unload, including their entity data.
        let old = std::sync::Arc::new(horizon_client::chunk::Chunk::empty(-40, 40));
        game.world.chunks.insert((-40, 40), old.clone());
        game.world.mark_dirty((-40, 40));
        assert!(!game.chunk_loaded(far));
        assert!(game.chunk_set_forced(far, true));
        assert!(game.chunk_loaded(far), "loaded before returning");
        assert!(std::sync::Arc::ptr_eq(&old, &game.world.chunks[&(-40, 40)]));
        assert!(game.world.modified.contains(&(-40, 40)));
        assert!(!game.chunk_set_forced(far, true), "already forced");
        assert!(game.chunk_set_forced(near, true));
        assert_eq!(game.chunk_forced(far), Some(true));
        // The command's own set and order.
        assert!(game.streaming.forced.contains(&(40, -7)));
        let listed = game.level_forced_chunks(level).unwrap();
        // Signed packed positions: z first, then x.
        assert_eq!(listed, vec![[40, -7], [-3, 2]]);
        assert!(game.chunk_set_forced(far, false));
        assert!(!game.chunk_set_forced(far, false), "already clear");
        assert_eq!(game.level_forced_chunks(level), Some(vec![[-3, 2]]));
        assert!(!game.streaming.forced.contains(&(40, -7)));
        // Outside the world.
        // Unchanged adds and removals do not load a missing column.
        let pending = game.level_chunk_ref(level, [200, 200]).unwrap();
        assert!(game.streaming.set_forced(200, 200, true));
        assert!(!game.chunk_loaded(pending));
        assert!(!game.chunk_set_forced(pending, true));
        assert!(!game.chunk_loaded(pending));
        assert!(game.chunk_set_forced(pending, false));
        assert!(!game.chunk_loaded(pending));
        assert!(game.level_chunk_ref(level, [1_875_000, 0]).is_none());
        assert!(game.level_chunk_ref(level, [0, -1_875_001]).is_none());
    });
}

#[test]
#[ignore = "daily"]
fn forced_chunk_changes_the_ticket_sources_and_the_saved_set() {
    with_chunk_streaming(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let chunk = game.level_chunk_ref(level, [5, 6]).unwrap();
        assert!(game.chunk_set_forced(chunk, true));
        assert!(game.levels_to_tick().contains(&game.dim));
        game.save_chunk_tickets().unwrap();
        assert!(game.save.load_forced_chunks().contains(&(5, 6)));
        assert!(game.chunk_set_forced(chunk, false));
        game.save_chunk_tickets().unwrap();
        assert!(game.save.load_forced_chunks().is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn forced_chunks_of_a_parked_level_and_stale_handles() {
    with_chunk_streaming(|game| {
        let stale_epoch = WorldEpoch::new(game.native_lifecycle.epoch().unwrap().get() + 1);
        let level = game.level(game.dim.id()).unwrap();
        let stale_level = LevelRef::new(stale_epoch, level.dimension());
        let stale = ChunkRef::new(stale_level, [0, 0]);
        assert_eq!(game.chunk_forced(stale), None);
        assert!(!game.chunk_set_forced(stale, true));
        assert_eq!(game.level_forced_chunks(stale_level), None);
        assert!(game.level_chunk_ref(stale_level, [0, 0]).is_none());
        // A level the server has not opened.
        let other = if game.dim == Dim::Nether {
            Dim::End
        } else {
            Dim::Nether
        };
        let parked = LevelRef::new(level.epoch(), other.key());
        let chunk = ChunkRef::new(parked, [1, 1]);
        assert_eq!(game.chunk_forced(chunk), None);
        assert!(!game.chunk_set_forced(chunk, true));
        // Opened, then parked.
        let back = game.dim;
        game.enter_level(other).unwrap();
        game.enter_level(back).unwrap();
        assert_eq!(game.chunk_forced(chunk), Some(false));
        assert!(!game.chunk_loaded(chunk));
        assert!(game.chunk_set_forced(chunk, true));
        assert!(
            game.chunk_loaded(chunk),
            "parked level loaded before returning"
        );
        assert_eq!(game.dim, back, "forcing must not switch the acting level");
        assert_eq!(game.level_forced_chunks(parked), Some(vec![[1, 1]]));
        assert_eq!(game.level_forced_chunks(level), Some(vec![]));
        assert!(game.levels_to_tick().contains(&other));
        assert!(game.chunk_set_forced(chunk, false));
        assert!(!game.levels_to_tick().contains(&other));
    });
}

include!("tests_tickets.rs");
include!("tests_light_and_brush.rs");
