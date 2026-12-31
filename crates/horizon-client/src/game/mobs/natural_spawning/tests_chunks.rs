/// `Level.hasNearbyAlivePlayer` as spawners ask it, against the same
/// test on every player's full record (`level_players`).
#[test]
#[ignore = "daily"]
fn alive_player_near_tests_guests_where_they_stand() {
    use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::{atomic::AtomicI32, mpsc};
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    let net = NetConfig {
        announce: false,
        ..NetConfig::lan(0, "spawner-players-test".into(), 8)
    };
    game.lan_host(
        super::super::lan::LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        net,
        HubConfig {
            default_game_mode: 0,
            guest_commands: true,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: Dim::Overworld.id().into(),
            allow_flight: false,
            seed: 0,
            max_players: 8,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();
    // (x, dead, spectator): alive at 20, dead at 5, a spectator at 2.
    for (conn, (x, dead, spectator)) in
        [(20.5, false, false), (5.5, true, false), (2.5, false, true)]
            .into_iter()
            .enumerate()
    {
        let conn = conn as u32 + 2;
        let (tx, _rx) = mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn,
                uuid: u128::from(conn),
                name: format!("Near{conn}"),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            conn as i32,
            [x, 64.0, 0.5],
            1,
        );
        guest.placed = true;
        guest.loaded = true;
        guest.dead = dead;
        if spectator {
            guest.game_mode = 3;
        }
        game.lan.as_mut().unwrap().hub.guests.push(guest);
    }
    let full = |game: &Game, x: f64, range: f64| {
        game.level_players()
            .iter()
            .any(|p| p.alive_near(x, 64.0, 0.5, range))
    };
    for (x, range, near) in [
        (0.5, 16.0, false),   // only the dead and the spectator in range
        (5.5, 16.0, true),    // the live one 15 away
        (4.4, 16.0, false),   // 16.1 away
        (4.5, 16.0, false),   // 16 away: not below the range
        (-500.0, -1.0, true), // any distance
        (36.4, 16.0, true),
    ] {
        assert_eq!(
            game.alive_player_near(x, 64.0, 0.5, range),
            near,
            "{x} {range}"
        );
        assert_eq!(full(&game, x, range), near, "{x} {range}");
    }
    let node = mod_api::PermissionNode::new(
        "staff-tools.vanish.see",
        mod_api::PermissionValueType::Boolean,
    );
    assert!(game.spawning_players().iter().any(|p| p.uuid == 4));
    assert!(
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_node_hidden(4, Some(node.clone()))
    );
    assert!(!game.spawning_players().iter().any(|p| p.uuid == 4));
    assert!(game.spawning_players().iter().any(|p| p.uuid == 2));
    let trial_detects = |game: &Game| {
        use horizon_client::mobs::trial_spawner::TrialSpawnerLevel;
        TrialSpawnerLevel::players(&game.natural_level())
            .iter()
            .any(|p| horizon_client::lan::playerdata::ints_uuid(p.uuid) == 2)
    };
    assert!(trial_detects(&game));
    let hub = &mut game.lan.as_mut().unwrap().hub;
    assert!(hub.set_node_hidden(2, Some(node)));
    assert!(!trial_detects(&game));
    assert!(!game.spawning_players().iter().any(|p| p.uuid == 2));
    assert!(!game.alive_player_near(20.5, 64.0, 0.5, -1.0));
    assert!(!full(&game, 20.5, -1.0));
    assert!(game.level_player_uuids(game.dim.id()).any(|uuid| uuid == 2));
    let players = game.level_players();
    assert_eq!(
        NearestPlayers::new(&players)
            .nearest(20.5, 64.0, 0.5)
            .unwrap()
            .uuid,
        3
    );
    game.lan.as_mut().unwrap().hub.set_node_hidden(2, None);
    assert!(game.alive_player_near(20.5, 64.0, 0.5, 1.0));
}

/// An End chunk read back from a save holds the table's first biome (badlands) in the
/// sections its widened column adds below Y 0 and above 255. Natural spawning reads the
/// level's own range (`getMinY` 0, `getMaxY` 255) and biomes clamped to it
/// (`getNoiseBiome`): next to a floor at Y 0 every monster list is the End's, and an
/// empty column's surface is the floor (#15880).
#[test]
#[ignore = "daily"]
fn end_spawning_reads_the_level_range_not_the_widened_column() {
    use horizon_client::chunk::LevelShape;
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    game.dim = Dim::End;
    game.world.shape = LevelShape::END;
    let end = world_biomes!(game).id("minecraft:the_end");
    // The column runs -64..320: quart rows 16..80 are the level's 0..256. The zoom
    // reaches into the neighbours.
    for (cx, cz) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
        let mut chunk = Chunk::with_layout(cx, cz, LevelShape::END.column());
        for qy in 16..80 {
            for qz in 0..4 {
                for qx in 0..4 {
                    chunk.set_biome_cell(qx, qy, qz, end);
                }
            }
        }
        game.world.chunks.insert((cx, cz), Arc::new(chunk));
    }
    let level = game.natural_level();
    for x in 0..16 {
        for z in 0..16 {
            for y in [1, 2, 3, 254, 255] {
                let list = spawn_selection::mobs_at(&level, Category::Monster, x, y, z);
                let types: Vec<&str> = list.iter().map(|e| e.entity.as_str()).collect();
                assert_eq!(types, ["minecraft:enderman"], "at {x} {y} {z}");
            }
        }
    }
    assert_eq!((level.min_y(), level.max_y()), (0, 255));
    assert_eq!(level.heightmap(Heightmap::WorldSurface, 3, 3), 0);
    assert_eq!(level.heightmap(Heightmap::MotionBlocking, 3, 3), 0);
}

/// A trial spawner builds its level every tick and reads the players only when it spawns, so
/// the level lists them when first read, each list on its own, and lists what the game holds.
#[test]
#[ignore = "daily"]
fn a_level_lists_its_players_when_it_first_reads_them() {
    use horizon_client::lan::playerdata::uuid_ints;
    use mod_api::{PermissionNode, PermissionValueType};
    use std::cell::LazyCell;

    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        game.level.player_uuid = Some(uuid_ints(1));
        let hub = &mut game.lan.as_mut().unwrap().hub;
        let node = PermissionNode::new("staff-tools.vanish.see", PermissionValueType::Boolean);
        hub.set_node_hidden(12, Some(node));
        let level = game.natural_level();
        assert!(LazyCell::get(&level.players).is_none());
        assert!(LazyCell::get(&level.nearest).is_none());
        assert_eq!(*level.nearest, [[0.5, 64.0, 0.5], [3.0, 64.0, 5.0]]);
        assert!(LazyCell::get(&level.players).is_none());
        let uuids: Vec<u128> = level.players.iter().map(|p| p.uuid).collect();
        assert_eq!(uuids, [1, 13]);
    });
}

#[test]
#[ignore = "daily"]
fn authoritative_world_border_gates_positions_and_whole_chunks() {
    use horizon_world::level::LevelAccess;
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        game.border.set_center([8.0, 8.0]);
        game.border.set_size(16.0);
        assert!(game.natural_level().can_spawn_in_chunk(0, 0));
        assert!(!game.natural_level().can_spawn_in_chunk(1, 0)); // unloaded
        game.border.set_size(15.5);
        assert!(!game.natural_level().can_spawn_in_chunk(0, 0)); // partial
        assert!(game.natural_level().within_world_border(1, 1));
        assert!(!game.natural_level().within_world_border(0, 0));
        game.with_level(|_, level, _| {
            assert!(level.within_world_border(BlockPos::new(1, 64, 1)));
            assert!(!level.within_world_border(BlockPos::new(0, 64, 0)));
        });
        game.border.set_size(16.5);
        assert!(game.natural_level().can_spawn_in_chunk(0, 0));
        assert!(game.mob_world_base(&[]).within_world_border(0, 0));
        assert!(!game.mob_world_base(&[]).within_world_border(17, 0));
    });
}

#[test]
#[ignore = "daily"]
fn world_border_outer_chunk_gate_keeps_attempt_randomness() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        // Only the center chunk can tick: its eight neighbors are loaded,
        // but none of those has all its own neighbors. The center is partial.
        for x in -1..=1 {
            for z in -1..=1 {
                let mut chunk = Chunk::empty(x, z);
                chunk.lit = x == 0 && z == 0;
                game.world.chunks.insert((x, z), Arc::new(chunk));
            }
        }
        game.tickets.update(None);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap());
        game.border.set_center([8.0, 8.0]);
        game.border.set_size(2.0);
        let mut scratch = SpawnScratch::default();
        game.spawning_chunks(&game.level_players(), &mut scratch);
        assert_eq!(scratch.candidates, vec![(0, 0)]);
        assert!(
            game.ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS)
        );
        // A contained chunk must actually reach the spawning pass, so an
        // empty category list cannot satisfy the rejected-chunk assertion.
        game.border.set_size(64.0);
        game.world.random.set_seed(12345);
        game.spawn_natural();
        assert_ne!(
            game.world.random.next_long(),
            LegacyRandom::new(12345).next_long()
        );
        game.world.inhabited.clear();
        game.border.set_size(2.0);
        game.world.random.set_seed(12345);
        game.spawn_natural();
        // No shuffle draw for one candidate, and no attempt draws for a
        // rejected chunk. Inhabited time still advances before the gate.
        assert_eq!(game.world.inhabited.get(&(0, 0)), Some(&1));
        assert_eq!(
            game.world.random.next_long(),
            LegacyRandom::new(12345).next_long()
        );
    });
}

/// Past view distance 32 the monsters in chunks only the render distance keeps resident are
/// not counted; those within 34 chunks (vanilla's `FULL` square at 32) still are.
#[test]
#[ignore = "daily"]
fn far_monsters_past_vanillas_view_distance_leave_the_cap_open() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        for x in [0, 34, 35] {
            game.world
                .chunks
                .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
        }
        game.settings.render_distance = 128;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap());
        game.update_chunk_tickets();
        let monsters = |game: &mut Game<'_>, chunk_x: i32| {
            game.mobs.clear();
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let at = Vec3::new(f64::from(chunk_x * 16) + 8.5, 64.0, 8.5);
            game.mobs
                .extend((0..71).map(|id| Mob::new(id, kind.clone(), at, 0.0)));
            let level = game.natural_level();
            let catalog = crate::game::general::general_type_catalog();
            let counted = game.natural_counted(&catalog);
            let player = vec![SpawnPlayer {
                position: [8.5, 64.0, 8.5],
                spectator: false,
            }];
            let state = game.natural_spawn_state(&level, 289, player, Default::default(), &counted);
            let can = state.can_spawn_global(Category::Monster);
            assert_eq!(state.counts().1, game.natural_category_counts());
            can
        };
        assert!(monsters(game, 35));
        assert!(!monsters(game, 34));
        game.settings.render_distance = 32;
        assert!(!monsters(game, 35));
    });
}

#[test]
#[ignore = "daily"]
fn spawn_mobs_off_keeps_inhabited_shuffle_thunder_and_counts() {
    use horizon_client::gamerules::Value;
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        // Two ticking candidate chunks `(0, 0)` and `(1, 0)` surrounded by
        // their eight loaded neighbors so `ticking_chunk` accepts both and
        // `Util.shuffle` draws from the level random.
        for x in -1..=2 {
            for z in -1..=1 {
                let mut chunk = Chunk::empty(x, z);
                chunk.lit = (x == 0 || x == 1) && z == 0;
                game.world.chunks.insert((x, z), Arc::new(chunk));
            }
        }
        game.tickets.update(None);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap());
        let mut scratch = SpawnScratch::default();
        let spawnable = game.spawning_chunks(&game.level_players(), &mut scratch);
        assert_eq!(scratch.candidates.len(), 2);
        assert!(scratch.candidates.contains(&(0, 0)));
        assert!(scratch.candidates.contains(&(1, 0)));

        assert!(game.ui.rules.set("spawn_mobs", Value::Bool(false)));
        game.world.inhabited.clear();
        game.spawn_counts.clear();
        game.regions.last_caps = None;
        game.world.random.set_seed(12345);
        let mut expected_rng =
            horizon_core::random::LevelRandom::for_level(LegacyRandom::new(12345));
        let mut expected_chunks = vec![(0, 0), (1, 0)];
        shuffle_spawning_chunks(&mut expected_chunks, &mut expected_rng);

        game.spawn_natural();

        // Inhabited time still increments, shuffle still draws once from
        // the level random, counts are refreshed, and no spawn attempts run.
        assert_eq!(game.world.inhabited.get(&(0, 0)), Some(&1));
        assert_eq!(game.world.inhabited.get(&(1, 0)), Some(&1));
        assert_eq!(game.world.random.next_long(), expected_rng.next_long());
        assert_eq!(game.spawn_counts.get(&game.dim), Some(&(spawnable, [0; 8])));
        assert_eq!(game.regions.last_caps, Some((spawnable, [0; 8])));
        assert!(game.mobs.is_empty());

        // With thunder active, `thunder_pass` also still rolls per chunk.
        game.world.weather = horizon_client::world::Weather {
            clear_time: 0,
            rain_time: 6000,
            thunder_time: 6000,
            raining: true,
            thundering: true,
            rain_level: (1.0, 1.0),
            thunder_level: (1.0, 1.0),
        };
        assert!(game.thundering_now());
        game.world.random.set_seed(12345);
        let mut expected_thunder_rng =
            horizon_core::random::LevelRandom::for_level(LegacyRandom::new(12345));
        let mut expected_thunder_chunks = vec![(0, 0), (1, 0)];
        shuffle_spawning_chunks(&mut expected_thunder_chunks, &mut expected_thunder_rng);
        for _ in 0..2 {
            assert_ne!(expected_thunder_rng.next_int_bound(100_000).unwrap(), 0);
        }
        game.spawn_natural();
        assert_eq!(game.world.inhabited.get(&(0, 0)), Some(&2));
        assert_eq!(game.world.inhabited.get(&(1, 0)), Some(&2));
        assert_eq!(
            game.world.random.next_long(),
            expected_thunder_rng.next_long()
        );
        assert!(game.mobs.is_empty());
    });
}

/// #11375: `ServerChunkCache.tickSpawningChunk` rolls thunder and runs
/// spawn attempts per chunk on the same level random stream, rather than
/// grouping every chunk's thunder roll ahead of all spawn attempts.
#[test]
#[ignore = "daily"]
fn thunder_rolls_interleave_per_chunk_with_natural_spawns() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in -1..=2 {
            for z in -1..=1 {
                let mut chunk = Chunk::empty(x, z);
                chunk.lit = (x == 0 || x == 1) && z == 0;
                game.world.chunks.insert((x, z), Arc::new(chunk));
            }
        }
        for x in 0..32 {
            for z in 0..16 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
        game.install_live_features();
        let plains = u32::from(game.res.biomes().id("minecraft:plains"));
        for &(cx, cz) in &[(0, 0), (1, 0)] {
            let chunk = Arc::make_mut(game.world.chunks.get_mut(&(cx, cz)).unwrap());
            for section in &mut chunk.sections {
                let section = Arc::make_mut(section);
                for i in 0..64 {
                    section.biomes.set(i, plains);
                }
            }
        }
        game.tickets.update(None);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap());
        game.world.weather = horizon_client::world::Weather {
            clear_time: 0,
            rain_time: 6000,
            thunder_time: 6000,
            raining: true,
            thundering: true,
            rain_level: (1.0, 1.0),
            thunder_level: (1.0, 1.0),
        };
        assert!(game.thundering_now());
        assert!(
            game.ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS)
        );

        // Part 1: pick a seed whose post-shuffle draws are (miss, hit) if
        // the two chunks' thunder rolls ran back-to-back. Because chunk 0's
        // spawn attempts consume level random draws before chunk 1's thunder
        // roll, chunk 1 must not see that second draw as a hit.
        let mut grouped_hit_seed = 0i64;
        loop {
            let mut probe =
                horizon_core::random::LevelRandom::for_level(LegacyRandom::new(grouped_hit_seed));
            let mut chunks = vec![(0, 0), (1, 0)];
            shuffle_spawning_chunks(&mut chunks, &mut probe);
            if probe.next_int_bound(100_000) != Ok(0) && probe.next_int_bound(100_000) == Ok(0) {
                break;
            }
            grouped_hit_seed += 1;
        }
        game.world.random.set_seed(grouped_hit_seed);
        let lcg_before = game.block_ticks.random_tick_value;
        game.bolts.clear();
        game.spawn_natural();
        assert_eq!(
            game.block_ticks.random_tick_value, lcg_before,
            "chunk 0's spawn draws must advance the level stream before chunk 1's thunder roll"
        );
        assert!(game.bolts.is_empty());

        // Part 2: pick a seed whose first post-shuffle thunder roll hits,
        // verifying the pass exits the level borrow to strike chunk 0,
        // resumes spawning, and ticks the fresh weather bolt this tick.
        let mut first_hit_seed = 0i64;
        loop {
            let mut probe =
                horizon_core::random::LevelRandom::for_level(LegacyRandom::new(first_hit_seed));
            let mut chunks = vec![(0, 0), (1, 0)];
            shuffle_spawning_chunks(&mut chunks, &mut probe);
            if probe.next_int_bound(100_000) == Ok(0) {
                break;
            }
            first_hit_seed += 1;
        }
        game.world.random.set_seed(first_hit_seed);
        let lcg_before = game.block_ticks.random_tick_value;
        game.bolts.clear();
        game.spawn_natural();
        assert_eq!(
            game.block_ticks.random_tick_value,
            lcg_before.wrapping_mul(3).wrapping_add(1_013_904_223),
            "chunk 0's thunder hit draws one strike column from the randValue LCG"
        );
        assert_eq!(game.bolts.len(), 1, "chunk 0's hit spawns a weather bolt");
        assert_eq!(
            game.bolts[0].life(),
            1,
            "the weather bolt ticks in the same server tick it spawned"
        );
    });
}

/// A chunk made in place of a saved one that did not read gets no animals of its own: the
/// saved ones are stored beside it, and a pack would join them on every visit.
#[test]
#[ignore = "daily"]
fn a_stand_in_chunk_gets_no_generation_animals() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let terrain = VanillaTerrain::new(
            horizon_client::vanillagen::TerrainResources {
                dir: &root.join("worldgen"),
                data: Some(&game.pack.data_changes),
                registry: &game.pack.assets.registry,
                biomes: &game.res.core.biomes,
                item_data: &game.res.core.item_data,
            },
            42,
        )
        .unwrap();
        game.end.set_locator(Some(Arc::new(terrain)));
        let registry = &game.pack.assets.registry;
        let grass = registry.default_state("minecraft:grass_block").unwrap().0;
        let plains = u32::from(game.res.biomes().id("minecraft:plains"));
        game.install_live_features();
        let mut animals = |stand_in: bool| {
            for key in (0..64).map(|i| (i % 8, i / 8)) {
                let mut chunk = Chunk::empty(key.0, key.1);
                for (x, z) in (0..256).map(|i| (i % 16, i / 16)) {
                    chunk.set(x, 63, z, grass);
                }
                for section in &mut chunk.sections {
                    let section = Arc::make_mut(section);
                    section.light = horizon_client::chunk::Light::Uniform(0xf0);
                    for i in 0..64 {
                        section.biomes.set(i, plains);
                    }
                }
                (chunk.lit, chunk.fresh, chunk.stand_in) = (true, true, stand_in);
                game.world.chunks.insert(key, Arc::new(chunk));
            }
            let before = game.mobs.len();
            game.spawn_fresh_chunks();
            assert!(!game.world.chunks.has_fresh());
            game.mobs.len() - before
        };
        assert_eq!(animals(true), 0);
        assert_ne!(animals(false), 0);
    });
}

/// #11375: `advance_spawning_chunks` interleaves each random-ticking
/// chunk's thunder roll with that chunk's spawn draws on the shared level
/// random stream, yields on a hit so the caller can strike before the
/// chunk's spawns, and skips thunder rolls for non-random-ticking chunks.
#[test]
fn advance_spawning_chunks_interleaves_thunder_rolls_and_spawns_per_chunk() {
    let chunks = [(0, 0), (1, 0), (2, 0)];
    let is_random_ticking = |cx: i32, _cz: i32| cx != 1;
    // Find a seed where chunk 0 misses, chunk 0's spawn draw advances the
    // stream, chunk 1 skips thunder (not random-ticking) and draws for
    // spawns, and chunk 2's thunder roll hits (0 of 100_000).
    let mut seed = 0i64;
    loop {
        let mut probe = LevelRandom::for_level(LegacyRandom::new(seed));
        let r0 = probe.next_int_bound(100_000).unwrap();
        let _spawn0 = probe.next_int_bound(16).unwrap();
        let _spawn1 = probe.next_int_bound(16).unwrap();
        let r2 = probe.next_int_bound(100_000).unwrap();
        if r0 != 0 && r2 == 0 {
            break;
        }
        seed += 1;
    }

    // Independent vanilla reference trace: per chunk, roll thunder (if
    // random-ticking), on hit consume a strike draw, then consume the
    // chunk's spawn draw.
    let mut reference = LevelRandom::for_level(LegacyRandom::new(seed));
    assert_ne!(reference.next_int_bound(100_000).unwrap(), 0);
    let ref_spawn0 = reference.next_int_bound(16).unwrap();
    let ref_spawn1 = reference.next_int_bound(16).unwrap();
    assert_eq!(reference.next_int_bound(100_000).unwrap(), 0);
    let ref_strike2 = reference.next_double();
    let ref_spawn2 = reference.next_int_bound(16).unwrap();

    // Grouped order (all thunder rolls ahead of spawns) would NOT hit on
    // chunk 2 for this seed.
    let mut grouped = LevelRandom::for_level(LegacyRandom::new(seed));
    let _grouped_r0 = grouped.next_int_bound(100_000).unwrap();
    assert_ne!(grouped.next_int_bound(100_000).unwrap(), 0);

    let mut random = LevelRandom::for_level(LegacyRandom::new(seed));
    let mut cursor = 0usize;
    let mut rolled_current = false;
    let mut events: Vec<(&str, (i32, i32))> = Vec::new();
    let mut spawn_draws = Vec::new();
    let mut strike_draw = None;

    loop {
        let hit = advance_spawning_chunks(
            &chunks,
            &mut cursor,
            &mut rolled_current,
            &mut random,
            is_random_ticking,
            |chunk, rng| {
                events.push(("spawn", chunk));
                spawn_draws.push(rng.next_int_bound(16).unwrap());
            },
            |_| {},
        );
        let Some(chunk) = hit else {
            break;
        };
        events.push(("strike", chunk));
        strike_draw = Some(random.next_double());
        rolled_current = true;
    }

    assert_eq!(
        events,
        vec![
            ("spawn", (0, 0)),
            ("spawn", (1, 0)),
            ("strike", (2, 0)),
            ("spawn", (2, 0)),
        ]
    );
    assert_eq!(strike_draw, Some(ref_strike2));
    assert_eq!(spawn_draws, vec![ref_spawn0, ref_spawn1, ref_spawn2]);
    assert_eq!(random.next_long(), reference.next_long());
}

fn player(x: f64, y: f64, z: f64, spectator: bool) -> LevelPlayer {
    // Each player is someone of its own: the counter tells them apart.
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    LevelPlayer {
        uuid: u128::from(NEXT.fetch_add(1, Ordering::Relaxed)),
        position: Vec3::new(x, y, z),
        bounds: Aabb::new(Vec3::new(x, y, z), Vec3::new(x, y, z)),
        alive: true,
        creative: false,
        spectator,
    }
}

#[test]
fn skip_fakes_leaves_the_same_players_scanning_or_hashing() {
    let crowd: Vec<LevelPlayer> = (0..100u128)
        .map(|uuid| LevelPlayer {
            uuid,
            ..player(uuid as f64, 64.0, 0.0, false)
        })
        .collect();
    let cases: [Vec<u128>; 3] = [
        Vec::new(),
        vec![3, 40, 99, 500],
        (0..100).step_by(3).collect(),
    ];
    for fakes in cases {
        let mut skipped = crowd.clone();
        skip_fakes(&mut skipped, &fakes);
        let uuids: Vec<u128> = skipped.iter().map(|p| p.uuid).collect();
        let expected: Vec<u128> = (0..100).filter(|u| !fakes.contains(u)).collect();
        assert_eq!(uuids, expected, "{} fake players", fakes.len());
    }
}

/// A chunk in a player's spawning area but past 128 blocks is a spawning
/// chunk only while a ticket forces it; a chunk outside the area never is.
#[test]
fn a_forcing_ticket_makes_a_far_chunk_in_the_area_a_spawning_chunk() {
    let players = [player(8.0, 64.0, 8.0, false)];
    let mut scratch = SpawnScratch::default();
    let corner = (8, 8);
    let count = scratch.collect(&players, |_| false, |_| true);
    assert_eq!(count, 289);
    assert!(
        !scratch.candidates.contains(&corner),
        "no player within 128 blocks"
    );
    assert!(scratch.candidates.contains(&(1, 1)));
    scratch.collect(&players, |c| c == corner || c == (30, 30), |_| true);
    assert!(scratch.candidates.contains(&corner));
    assert!(
        !scratch.candidates.contains(&(-8, -8)),
        "only the held chunk"
    );
    assert!(!scratch.candidates.contains(&(30, 30)), "outside the area");
}

/// A far spectator's square counts toward the spawnable chunks only while
/// `spectatorsGenerateChunks` is on.
#[test]
fn spectators_count_toward_spawnable_chunks_only_when_they_generate_chunks() {
    for (rule, count) in [(true, 2 * 289), (false, 289)] {
        let mut players = vec![
            player(8.0, 64.0, 8.0, false),
            player(8000.0, 64.0, 8.0, true),
        ];
        skip_spectators(&mut players, rule);
        let mut scratch = SpawnScratch::default();
        assert_eq!(
            scratch.collect(&players, |_| false, |_| true),
            count,
            "{rule}"
        );
    }
}

/// The candidates as a scan of every player's squares finds them, sorted
/// (the counter's order is the parity harness's): the union, close to any
/// player that holds the chunk. Returns the union's size too.
fn uncached_candidates(players: &[LevelPlayer]) -> (i32, Vec<(i32, i32)>) {
    let mut order = Vec::new();
    let mut close = Vec::new();
    let mut seen = HashMap::new();
    for p in players {
        let (pcx, pcz) = SpawnScratch::chunk(p);
        for dx in -8..=8 {
            for dz in -8..=8 {
                let key = (pcx + dx, pcz + dz);
                let i = *seen.entry(key).or_insert_with(|| {
                    order.push(key);
                    close.push(false);
                    order.len() - 1
                });
                close[i] |= close_enough_for_spawning(p, key);
            }
        }
    }
    let kept = order.iter().zip(&close).filter(|c| *c.1).map(|c| *c.0);
    (order.len() as i32, sorted(&kept.collect::<Vec<_>>()))
}
fn sorted(chunks: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut sorted = chunks.to_vec();
    sorted.sort_unstable();
    sorted
}

#[test]
fn spawn_candidates_keep_order_and_live_proximity_across_cache_hits() {
    let mut players = vec![
        player(0.0, 64.0, 0.0, false),
        player(16.0, 64.0, 0.0, false),
    ];
    let mut scratch = SpawnScratch::default();
    // Two adjacent 17x17 squares: the first square, then the new east edge.
    assert_eq!(scratch.collect(&players, |_| false, |_| true), 306);
    assert!(scratch.candidates.contains(&(-8, 0)));
    // Spawning consumes the working list; the next pass must not care.
    scratch.candidates.reverse();
    scratch.candidates.truncate(3);
    // Moving inside its chunk takes player 0 out of range of the west edge.
    players[0].position.x = 15.5;
    assert_eq!(scratch.collect(&players, |_| false, |_| true), 306);
    assert!(!scratch.candidates.contains(&(-8, 0)));
    assert_eq!(sorted(&scratch.candidates), uncached_candidates(&players).1);
    // Nothing is close to spectators, though the squares still count.
    for p in &mut players {
        p.spectator = true;
    }
    assert_eq!(scratch.collect(&players, |_| false, |_| true), 306);
    assert!(scratch.candidates.is_empty());
    for p in &mut players {
        p.spectator = false;
    }
    // Player 1 near its chunk's east side reaches the middle of chunk 9.
    players[1].position.x = 31.9;
    assert_eq!(scratch.collect(&players, |_| false, |_| true), 306);
    assert!(scratch.candidates.contains(&(9, 0)));
    assert_eq!(sorted(&scratch.candidates), uncached_candidates(&players).1);
    // `keep` filters without reordering.
    scratch.collect(&players, |_| false, |(x, z)| x == z);
    let diagonal: Vec<_> = uncached_candidates(&players)
        .1
        .into_iter()
        .filter(|&(x, z)| x == z)
        .collect();
    assert!(diagonal.len() > 1);
    assert_eq!(sorted(&scratch.candidates), diagonal);
}

/// Players walking, crossing borders, meeting, splitting, joining, leaving
/// and swapping order: every pass matches the uncached collection.
#[test]
#[ignore = "daily"]
fn spawn_candidates_match_the_uncached_union_while_players_move() {
    let mut seed = 0x5DEECE66Du64;
    let mut next = move |bound: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % bound
    };
    let mut players: Vec<LevelPlayer> = [0.0, 40.0, 300.0, 1200.0, -500.0]
        .iter()
        .map(|&x| player(x, 64.0, x / 2.0, false))
        .collect();
    let mut scratch = SpawnScratch::default();
    for step in 0..3000 {
        match next(40) {
            0 if players.len() < 8 => {
                let x = next(1200) as f64 - 600.0;
                let at = next(players.len() as u64 + 1) as usize;
                players.insert(at, player(x, 64.0, -x, false));
            }
            1 if players.len() > 1 => {
                players.remove(next(players.len() as u64) as usize);
            }
            2 if players.len() > 1 => {
                let i = next(players.len() as u64 - 1) as usize;
                players.swap(i, i + 1);
            }
            3 => {
                let i = next(players.len() as u64) as usize;
                players[i].spectator = !players[i].spectator;
            }
            4 => {
                // Teleport onto another player: identical squares.
                let (i, j) = (next(players.len() as u64), next(players.len() as u64));
                players[i as usize].position = players[j as usize].position;
            }
            _ => {
                for p in &mut players {
                    p.position.x += next(13) as f64 - 6.0 + 0.37;
                    p.position.z += next(13) as f64 - 6.0 - 0.21;
                }
            }
        }
        let (count, expected) = uncached_candidates(&players);
        assert_eq!(
            scratch.collect(&players, |_| false, |_| true),
            count,
            "step {step}"
        );
        assert_eq!(sorted(&scratch.candidates), expected, "step {step}");
    }
}

/// The previous implementation of `SpawnScratch`, kept as the reference: each player's
/// overlapping neighbours from all pairs, each player's segment tested
/// against every earlier overlapping player, rebuilt incrementally.
#[derive(Default)]
struct ReferenceScratch {
    candidates: Vec<(i32, i32)>,
    chunks: Vec<(i32, i32)>,
    neighbours: Vec<Vec<usize>>,
    segments: Vec<Vec<(i32, i32)>>,
    stale: Vec<bool>,
}
impl ReferenceScratch {
    fn holds(centre: (i32, i32), c: (i32, i32)) -> bool {
        centre.0.abs_diff(c.0) <= 8 && centre.1.abs_diff(c.1) <= 8
    }
    fn overlap(a: (i32, i32), b: (i32, i32)) -> bool {
        a.0.abs_diff(b.0) <= 16 && a.1.abs_diff(b.1) <= 16
    }
    fn prepare(&mut self, players: &[LevelPlayer]) {
        let n = players.len();
        let all = n != self.chunks.len();
        self.stale.clear();
        self.stale.resize(n, all);
        if !all {
            let mut moved = false;
            for m in 0..n {
                let (old, new) = (self.chunks[m], SpawnScratch::chunk(&players[m]));
                if old == new {
                    continue;
                }
                moved = true;
                self.stale[m] = true;
                for (i, p) in players.iter().enumerate().skip(m + 1) {
                    let c = SpawnScratch::chunk(p);
                    self.stale[i] |= Self::overlap(old, c) || Self::overlap(new, c);
                }
            }
            if !moved {
                return;
            }
        }
        self.chunks.clear();
        self.chunks.extend(players.iter().map(SpawnScratch::chunk));
        self.neighbours.resize_with(n, Vec::new);
        self.neighbours.truncate(n);
        self.segments.resize_with(n, Vec::new);
        self.segments.truncate(n);
        let chunks = &self.chunks;
        for (i, near) in self.neighbours.iter_mut().enumerate() {
            near.clear();
            near.extend((0..n).filter(|&j| j != i && Self::overlap(chunks[i], chunks[j])));
        }
        for (i, segment) in self.segments.iter_mut().enumerate() {
            if !self.stale[i] {
                continue;
            }
            let near = &self.neighbours[i];
            let earlier = &near[..near.partition_point(|&j| j < i)];
            let (pcx, pcz) = chunks[i];
            segment.clear();
            for dx in -8..=8 {
                for dz in -8..=8 {
                    let c = (pcx + dx, pcz + dz);
                    if !earlier.iter().any(|&j| Self::holds(chunks[j], c)) {
                        segment.push(c);
                    }
                }
            }
        }
    }
    fn collect(
        &mut self,
        players: &[LevelPlayer],
        mut forced: impl FnMut((i32, i32)) -> bool,
        mut keep: impl FnMut((i32, i32)) -> bool,
    ) -> i32 {
        self.prepare(players);
        self.candidates.clear();
        let mut count = 0;
        for (i, segment) in self.segments.iter().enumerate() {
            count += segment.len();
            let near = &self.neighbours[i];
            for &c in segment {
                let close = close_enough_for_spawning(&players[i], c)
                    || near.iter().any(|&j| {
                        Self::holds(self.chunks[j], c) && close_enough_for_spawning(&players[j], c)
                    })
                    || forced(c);
                if close && keep(c) {
                    self.candidates.push(c);
                }
            }
        }
        count as i32
    }
}

/// A small deterministic generator for the spawning-chunk comparisons.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, bound: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % bound.max(1)
    }
    /// Uniform in `[lo, hi)`.
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * (self.next(1 << 30) as f64 / f64::from(1u32 << 30))
    }
}

/// `n` players of one layout: packed, wide, two clusters 2000 chunks
/// apart, on chunk edges, negative, mixed; some spectators, some sharing a
/// chunk or a position, now and then a NaN position.
fn spawn_layout(rng: &mut Lcg, n: usize, layout: u64) -> Vec<LevelPlayer> {
    let mut players: Vec<LevelPlayer> = (0..n)
        .map(|_| {
            let (x, z) = match layout {
                0 => (rng.range(-40.0, 40.0), rng.range(-40.0, 40.0)),
                1 => (rng.range(-3000.0, 3000.0), rng.range(-3000.0, 3000.0)),
                2 => {
                    let off = if rng.next(2) == 0 { 32000.0 } else { 0.0 };
                    (
                        rng.range(-100.0, 100.0) + off,
                        rng.range(-100.0, 100.0) - off,
                    )
                }
                3 => {
                    let edge = [
                        0.0,
                        -1e-9,
                        1e-9,
                        15.999_999_999,
                        -0.0,
                        16.0 - 2f64.powi(-40),
                    ];
                    (
                        16.0 * (rng.next(41) as f64 - 20.0) + edge[rng.next(6) as usize],
                        16.0 * (rng.next(41) as f64 - 20.0) + edge[rng.next(5) as usize],
                    )
                }
                4 => (rng.range(-900.0, -1.0), rng.range(-900.0, -1.0)),
                _ => (rng.range(-400.0, 400.0), rng.range(-400.0, 400.0)),
            };
            player(x, 64.0, z, rng.next(100) < 15)
        })
        .collect();
    if n > 0 && rng.next(10) < 3 {
        for _ in 0..=rng.next(4) {
            let (a, b) = (rng.next(n as u64) as usize, rng.next(n as u64) as usize);
            let (x, z) = (players[b].position.x, players[b].position.z);
            players[a].position.x = x + rng.range(-2.0, 2.0);
            players[a].position.z = z + rng.range(-2.0, 2.0);
        }
    }
    if n > 0 && rng.next(20) == 0 {
        players[rng.next(n as u64) as usize].position.x = f64::NAN;
    }
    players
}

/// A `forced` of one of four kinds, by `kind`.
fn spawn_forced(kind: u64) -> impl Fn((i32, i32)) -> bool + Copy {
    let (f, salt) = (kind % 4, (kind / 16 % 1000) as i32);
    move |(x, z): (i32, i32)| match f {
        0 => false,
        1 => (x * 31 + z * 17 + salt).rem_euclid(7) == 0,
        2 => x.abs() + z.abs() > 10,
        _ => true,
    }
}
/// A `keep` of one of four kinds, by `kind`.
fn spawn_keep(kind: u64) -> impl Fn((i32, i32)) -> bool + Copy {
    let (k, salt) = (kind / 4 % 4, (kind / 16 % 1000) as i32);
    move |(x, z): (i32, i32)| match k {
        0 => true,
        1 => (x ^ z ^ salt) & 3 != 0,
        2 => x > z,
        _ => false,
    }
}

fn assert_same_spawning_chunks(
    scratch: &mut SpawnScratch,
    reference: &mut ReferenceScratch,
    players: &[LevelPlayer],
    kind: u64,
    what: &str,
) {
    let (forced, keep) = (spawn_forced(kind), spawn_keep(kind));
    let expected = reference.collect(players, forced, keep);
    assert_eq!(scratch.collect(players, forced, keep), expected, "{what}");
    // Same candidates; the pass walks them in the counter's order, not
    // the union's, so order is compared sorted.
    assert_eq!(
        sorted(&scratch.candidates),
        sorted(&reference.candidates),
        "{what}"
    );
}

/// The grid pass answers what the all-pairs version answered: the same
/// union size and the same candidates, for empty, lone,
/// packed, far apart, stacked, negative and edge players, spectators,
/// forced chunks and a `keep` that rejects some.
#[test]
#[ignore = "daily"]
fn spawning_chunks_match_the_all_pairs_version_on_generated_players() {
    let mut rng = Lcg(0x2545_F491_4F6C_DD1D);
    for case in 0..400 {
        let n = [0, 1, 2, 3, 8, 50, 300][rng.next(7) as usize];
        let n = if n == 300 && case % 4 != 0 { 13 } else { n };
        let layout = rng.next(6);
        let players = spawn_layout(&mut rng, n, layout);
        let kind = rng.next(1 << 20);
        let (mut scratch, mut reference) = (SpawnScratch::default(), ReferenceScratch::default());
        let what = format!("case {case}: {n} players, layout {layout}, filters {kind}");
        assert_same_spawning_chunks(&mut scratch, &mut reference, &players, kind, &what);
        // The cached union on a second pass with other filters.
        assert_same_spawning_chunks(&mut scratch, &mut reference, &players, kind / 3, &what);
    }
}

/// Passes over players who walk, cross chunk borders, jump far, stack on
/// one another, turn spectator, join, leave and swap order: the cached
/// union follows them exactly as the incremental all-pairs version did.
#[test]
#[ignore = "daily"]
fn spawning_chunks_match_the_all_pairs_version_while_players_move() {
    let mut rng = Lcg(0x9E37_79B9_7F4A_7C15);
    for run in 0..40 {
        let layout = rng.next(6);
        let n = rng.next(13) as usize;
        let mut players = spawn_layout(&mut rng, n, layout);
        let (mut scratch, mut reference) = (SpawnScratch::default(), ReferenceScratch::default());
        for step in 0..120 {
            let len = players.len() as u64;
            match rng.next(40) {
                0 if len < 30 => {
                    let joining = spawn_layout(&mut rng, 1, layout);
                    players.insert(rng.next(len + 1) as usize, joining[0].clone());
                }
                1 if len > 0 => {
                    players.remove(rng.next(len) as usize);
                }
                2 if len > 1 => {
                    let i = rng.next(len - 1) as usize;
                    players.swap(i, i + 1);
                }
                3 if len > 0 => {
                    let i = rng.next(len) as usize;
                    players[i].spectator = !players[i].spectator;
                }
                4 if len > 0 => {
                    let (a, b) = (rng.next(len) as usize, rng.next(len) as usize);
                    players[a].position = players[b].position;
                }
                5 if len > 0 => {
                    let i = rng.next(len) as usize;
                    players[i].position.x += if rng.next(2) == 0 { 40000.0 } else { -40000.0 };
                }
                _ => {
                    for p in &mut players {
                        p.position.x += rng.next(13) as f64 - 6.0 + 0.37;
                        p.position.z += rng.next(13) as f64 - 6.0 - 0.21;
                    }
                }
            }
            let kind = rng.next(1 << 20);
            let what = format!("run {run}, step {step}, {} players", players.len());
            assert_same_spawning_chunks(&mut scratch, &mut reference, &players, kind, &what);
        }
    }
}

/// A crowd of 300 packed players, then a third of them stepping a chunk
/// east, then seven leaving: one union, rebuilt twice, still the same.
#[test]
fn spawning_chunks_match_the_all_pairs_version_for_a_packed_crowd() {
    let mut rng = Lcg(7);
    for layout in [0, 2] {
        let mut players = spawn_layout(&mut rng, 300, layout);
        let (mut scratch, mut reference) = (SpawnScratch::default(), ReferenceScratch::default());
        assert_same_spawning_chunks(&mut scratch, &mut reference, &players, 0, "crowd");
        for p in &mut players[..100] {
            p.position.x += 9.0;
        }
        assert_same_spawning_chunks(&mut scratch, &mut reference, &players, 5, "moved");
        players.truncate(293);
        assert_same_spawning_chunks(&mut scratch, &mut reference, &players, 0, "left");
    }
}

/// The square's sure and unsure offsets agree with the distance test for
/// every position on a lattice of the centre chunk, its corners and the
/// last positions before its far edges included.
#[test]
fn square_reach_agrees_with_the_distance_test() {
    let (sure, maybe) = square_reach();
    assert_eq!((sure.len(), maybe.len()), (177, 64));
    // 0 sure, 1 unsure, 2 never.
    let mut reach = [2u8; SQUARE];
    for &k in sure {
        reach[usize::from(k)] = 0;
    }
    for &k in maybe {
        reach[usize::from(k)] = 1;
    }
    let lattice = |base: f64| {
        (0..=32).map(move |i| {
            if i == 32 {
                (base + 16.0).next_down()
            } else {
                base + f64::from(i) * 0.5
            }
        })
    };
    for (pcx, pcz) in [(0, 0), (-1, 5), (1000, -3000), (-134_217_000, 134_217_000)] {
        let (bx, bz) = (f64::from(pcx) * 16.0, f64::from(pcz) * 16.0);
        for x in lattice(bx) {
            for z in lattice(bz) {
                let p = player(x, 64.0, z, false);
                assert_eq!(SpawnScratch::chunk(&p), (pcx, pcz));
                assert!(SpawnScratch::inside(&p, (pcx, pcz)));
                for (k, &r) in reach.iter().enumerate() {
                    let c = (pcx + k as i32 / 17 - 8, pcz + k as i32 % 17 - 8);
                    let near = close_enough_for_spawning(&p, c);
                    assert!(r == 1 || near == (r == 0), "{k} from ({x}, {z})");
                }
            }
        }
    }
    assert!(!SpawnScratch::inside(
        &player(f64::NAN, 64.0, 0.0, false),
        (0, 0)
    ));
    let far = player(2_147_483_600.0, 64.0, 0.0, false);
    assert!(!SpawnScratch::inside(&far, SpawnScratch::chunk(&far)));
}

/// The grid finds the same player a look at every one finds, the first of
/// two at the same distance included, and never a spectator.
#[test]
fn nearest_players_find_what_a_scan_finds() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = |m: f64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % 1_000_000) as f64 / 1_000_000.0 * 2.0 * m - m
    };
    let mut players: Vec<LevelPlayer> = (0..150)
        .map(|i| player(next(3_000.0), 64.0 + next(60.0), next(3_000.0), i % 11 == 0))
        .collect();
    // Two at the same distance from the origin, the second one first in no cell order.
    players.push(player(300.0, 64.0, 0.0, false));
    players.push(player(-300.0, 64.0, 0.0, false));
    players.push(player(0.0, 64.0, 300.0, false));
    let grid = NearestPlayers::new(&players);
    let index = |p: Option<&LevelPlayer>| p.map(|p| std::ptr::from_ref(p) as usize);
    let mut probes: Vec<(f64, f64, f64)> = (0..400)
        .map(|_| (next(3_000.0), next(100.0), next(3_000.0)))
        .collect();
    probes.extend([(0.0, 64.0, 0.0), (1.0e12, 0.0, 0.0), (f64::NAN, 0.0, 0.0)]);
    for (x, y, z) in probes {
        assert_eq!(
            index(grid.nearest(x, y, z)),
            index(nearest_player(&players, x, y, z)),
            "({x}, {y}, {z})"
        );
    }
    players.push(player(NearestPlayers::FAR * 2.0, 64.0, 0.0, false));
    let grid = NearestPlayers::new(&players);
    assert!(grid.scan);
    for x in [0.0, NearestPlayers::FAR * 2.0] {
        assert_eq!(
            index(grid.nearest(x, 64.0, 0.0)),
            index(nearest_player(&players, x, 64.0, 0.0))
        );
    }
    let spectators: Vec<LevelPlayer> = (0..20)
        .map(|i| player(f64::from(i) * 100.0, 0.0, 0.0, true))
        .collect();
    assert!(
        NearestPlayers::new(&spectators)
            .nearest(0.0, 0.0, 0.0)
            .is_none()
    );
}

/// The question stands half an ulp short of a cell border. Player B (listed first) is two cells over, 64 + 2^-47
/// away, which rounds to 64; player A on the near side is exactly 64 away. The distances tie, so a scan finds B (the
/// first among equals); a search that stopped at the first ring on `<=` found A.
#[test]
fn a_rounded_distance_that_ties_a_player_in_a_further_ring_goes_to_the_earlier_one() {
    let q = 64.0 - 2.0_f64.powi(-47);
    let mut players = vec![
        player(128.0, 64.0, 0.0, false),
        player(-(2.0_f64.powi(-47)), 64.0, 0.0, false),
    ];
    for i in 0..9 {
        players.push(player(10_000.0 + f64::from(i) * 70.0, 64.0, 5_000.0, false));
    }
    assert_eq!(
        players[0].distance_sqr(q, 64.0, 0.0).to_bits(),
        players[1].distance_sqr(q, 64.0, 0.0).to_bits(),
        "the two distances tie"
    );
    let grid = NearestPlayers::new(&players);
    let found = grid
        .nearest(q, 64.0, 0.0)
        .map(|p| std::ptr::from_ref(p) as usize);
    let scanned = nearest_player(&players, q, 64.0, 0.0).map(|p| std::ptr::from_ref(p) as usize);
    assert_eq!(found, scanned);
    assert_eq!(found, Some(std::ptr::from_ref(&players[0]) as usize));
}
