#[test]
#[ignore = "daily"]
fn light_and_loaded_reads_match_the_games_query_and_load_nothing() {
    use horizon_client::chunk::Light;
    use mod_api::LevelHost;

    with_game(|game| {
        let mut chunk = Chunk::empty(0, 0);
        // Block light 5 and sky light 12 in the lowest section.
        Arc::make_mut(&mut chunk.sections[0]).light = Light::Uniform(0xC5);
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        let level = game.level(game.dim.id()).unwrap();
        let lit = [3, -60, 5];
        let sky = game.world.light(3, -60, 5) >> 4;
        let block = game.world.light(3, -60, 5) & 15;
        assert_eq!((sky, block), (12, 5));
        let chunks = game.world.chunks.len();
        let darken = game.sky_darken();

        game.with_level(|_, host, _| {
            assert_eq!(host.brightness(LightLayer::Block, lit), 5);
            assert_eq!(host.brightness(LightLayer::Sky, lit), 12);
            assert_eq!(host.raw_brightness(lit, 0), 12);
            assert_eq!(host.raw_brightness(lit, 9), 5);
            let pos = BlockPos::new(lit[0], lit[1], lit[2]);
            assert_eq!(
                host.raw_brightness(lit, darken),
                horizon_world::level::raw_brightness(&*host, pos, darken)
            );
            assert!(host.is_loaded([0, 319, 0]));
            assert!(!host.is_loaded([0, 320, 0]));
            assert!(!host.is_loaded([0, -65, 0]));
            assert!(!host.is_loaded([16, -60, 0]));
        });
        assert_eq!(
            game.level_brightness(level, LightLayer::Block, lit),
            Some(5)
        );
        assert_eq!(game.level_brightness(level, LightLayer::Sky, lit), Some(12));
        assert_eq!(
            game.level_brightness(level, LightLayer::Sky, [16, -60, 0]),
            None
        );
        assert_eq!(
            game.level_brightness(level, LightLayer::Sky, [0, 320, 0]),
            None
        );
        let stale = LevelRef::new(WorldEpoch::new(u64::MAX), game.dim.key());
        assert_eq!(game.level_brightness(stale, LightLayer::Sky, lit), None);
        assert_eq!(game.world.chunks.len(), chunks, "nothing was loaded");
    });
}

/// `check_light` queues the cell with the level's light edits, its state set to itself,
/// where the next update asks a `dynamic_light` block again and relights it; a stale
/// handle and a position that isn't loaded queue nothing.
#[test]
#[ignore = "daily"]
fn check_light_queues_the_cell_with_the_light_edits() {
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.world.light_edits.clear();
        let level = game.level(game.dim.id()).unwrap();
        let state = game.world.block(3, 64, 5).0;
        assert!(game.level_check_light(level, [3, 64, 5]));
        assert_eq!(game.world.light_edits, [((3, 64, 5), state, state)]);
        let stale = LevelRef::new(WorldEpoch::new(u64::MAX), game.dim.key());
        assert!(!game.level_check_light(stale, [3, 64, 5]));
        assert!(!game.level_check_light(level, [16, 64, 0]), "not loaded");
        assert!(
            !game.level_check_light(level, [3, 320, 5]),
            "above the world"
        );
        assert_eq!(game.world.light_edits.len(), 1);
    });
}

#[test]
#[ignore = "daily"]
fn load_chunk_brings_a_lit_full_chunk_under_a_ticket_that_expires_after_a_tick() {
    use crate::game::Dim;
    use horizon_client::streaming::MAX_CHUNK_COORDINATE;
    use mod_api::{ChunkLoadEvent, ChunkStatus, FullChunkStatus};

    struct Observer(Arc<Mutex<Vec<(String, [i32; 2], bool)>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Observer {
        fn chunk_load(&self, host: &mut dyn ServerHost, event: &mut ChunkLoadEvent<'_>) {
            let resident = host
                .level(event.dimension)
                .and_then(|lvl| lvl.chunk_ref(host, event.chunk))
                .is_some_and(|c| c.loaded(host));
            self.0
                .lock()
                .unwrap()
                .push((event.dimension.to_owned(), event.chunk, resident));
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new(
        "load_chunk_probe",
        Box::new(Observer(seen.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_chunk_streaming(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let target = [50, 50];
            let chunk_ref = level.chunk_ref(game, target).unwrap();
            assert!(!chunk_ref.loaded(game));

            // Synchronously loads to FULL (resident + lit) and fires chunk_load before returning.
            assert!(level.load_chunk(game, target));
            assert!(chunk_ref.loaded(game));
            assert_eq!(chunk_ref.status(game), Some(ChunkStatus::Full));
            assert_eq!(chunk_ref.full_status(game), Some(FullChunkStatus::Full));
            assert!(game.streaming.full_column_ready(&game.world, (50, 50)));
            assert!(!game.streaming.forced.contains(&(50, 50)));

            let target_loads: Vec<_> = seen
                .lock()
                .unwrap()
                .iter()
                .filter(|(dim, pos, _)| dim == "minecraft:overworld" && *pos == target)
                .cloned()
                .collect();
            assert_eq!(
                target_loads,
                vec![("minecraft:overworld".to_owned(), target, true)],
                "chunk_load fires once for the target while resident before returning"
            );

            // Calling again while FULL returns true immediately without firing chunk_load again.
            let before = seen.lock().unwrap().len();
            assert!(level.load_chunk(game, target));
            assert_eq!(seen.lock().unwrap().len(), before);

            // Tick T+1: UNKNOWN ticket survives one purge, holding (50, 50) while neighbours unload.
            // Ticket expiry is not physical unloading: the streaming sweep that unloads runs
            // only on a view-area change or every eighth tick, so tick until it has run.
            assert!(game.world.chunks.contains_key(&(51, 51)));
            game.streaming.purge_unknown_tickets();
            assert!(game.streaming.has_unknown_ticket((50, 50)));
            for _ in 0..16 {
                game.update_world();
                if !game.world.chunks.contains_key(&(51, 51)) {
                    break;
                }
            }
            assert!(game.world.chunks.contains_key(&(50, 50)));
            assert!(!game.world.chunks.contains_key(&(51, 51)));

            // Tick T+2: UNKNOWN ticket expires, and (50, 50) unloads at the next sweep.
            game.streaming.purge_unknown_tickets();
            assert!(!game.streaming.has_unknown_ticket((50, 50)));
            for _ in 0..16 {
                game.update_world();
                if !game.world.chunks.contains_key(&(50, 50)) {
                    break;
                }
            }
            assert!(!game.world.chunks.contains_key(&(50, 50)));

            // Refusals: stale handle, out of bounds, paused streaming.
            let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
            assert!(!stale.load_chunk(game, [50, 50]));
            assert!(!level.load_chunk(game, [MAX_CHUNK_COORDINATE + 1, 0]));
            assert!(!level.load_chunk(game, [i32::MIN, 0]));
            game.streaming.paused = true;
            assert!(!level.load_chunk(game, [60, 60]));
            game.streaming.paused = false;

            // Parked level: works without switching game.dim and keeps idle level open.
            game.enter_level(Dim::Nether).unwrap();
            game.streaming.paused = false;
            game.streaming.mesh = false;
            game.streaming.radius = 0;
            game.enter_level(Dim::Overworld).unwrap();
            let nether = game.level("minecraft:the_nether").unwrap();
            assert!(nether.load_chunk(game, [40, 40]));
            assert_eq!(game.dim, Dim::Overworld);
            let nether_chunk = nether.chunk_ref(game, [40, 40]).unwrap();
            assert!(nether_chunk.loaded(game));
            assert_eq!(nether_chunk.status(game), Some(ChunkStatus::Full));
            assert!(
                game.levels
                    .parked_of("minecraft:the_nether")
                    .unwrap()
                    .streaming
                    .has_unknown_ticket((40, 40))
            );
            let nether_loads: Vec<_> = seen
                .lock()
                .unwrap()
                .iter()
                .filter(|(dim, pos, _)| dim == "minecraft:the_nether" && *pos == [40, 40])
                .cloned()
                .collect();
            assert_eq!(
                nether_loads,
                vec![("minecraft:the_nether".to_owned(), [40, 40], true)]
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn load_chunk_refuses_clients() {
    use super::super::native_entity_refs::tests::with_client_game;

    with_client_game(|game| {
        let level = LevelRef::new(WorldEpoch::new(0), game.dim.key());
        assert!(!level.load_chunk(game, [0, 0]));
    });
}

#[test]
#[ignore = "daily"]
fn brush_block_advances_dusted_unpacks_loot_and_completes_on_tenth_stroke() {
    use horizon_client::containers::BlockEntity;
    use horizon_core::nbt::Tag;
    use horizon_items::items::ItemStack;

    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        let loot = horizon_world::loot::LootData::load(
            &game.options.resources,
            &Default::default(),
            game.res.item_defaults(),
        )
        .unwrap();
        game.server_loot.set(Some(Arc::new(loot)));
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level(game.dim.id()).unwrap();
        let pos = [3, 64, 5];
        let sand = game
            .pack
            .assets
            .registry
            .default_state("minecraft:suspicious_sand")
            .unwrap();
        assert_eq!(
            game.level_set_block(level, pos, sand, BlockUpdateFlags::NONE),
            Ok(true)
        );
        if let Some(BlockEntity::Brushable(b)) = game.world.block_entities.get_mut(&(3, 64, 5)) {
            b.loot_table = Some(Tag::String("minecraft:archaeology/desert_pyramid".into()));
        } else {
            panic!("suspicious_sand should create a Brushable block entity");
        }
        // Holding a brush must not be required or worn by `LevelRef::brush_block`.
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:brush", 1));
        let initial_damage = game.inventory[game.selected].as_ref().unwrap().damage;

        let expected_dusted = ["1", "1", "2", "2", "2", "3", "3", "3", "3"];
        for (i, expected) in expected_dusted.iter().enumerate() {
            assert!(
                !level.brush_block(game, pos, Direction::Up, None, None),
                "stroke {} should not complete",
                i + 1
            );
            // A second stroke inside the 10-tick cooldown must not count.
            game.world.game_time += 5;
            assert!(
                !level.brush_block(game, pos, Direction::East, None, None),
                "cooldown stroke after stroke {} should not count",
                i + 1
            );
            let state = game
                .pack
                .assets
                .registry
                .state(game.world.block(pos[0], pos[1], pos[2]))
                .unwrap();
            assert_eq!(state.name, "minecraft:suspicious_sand");
            assert_eq!(
                state.properties.get("dusted").map(String::as_str),
                Some(*expected),
                "dusted after stroke {}",
                i + 1
            );
            if i == 0 {
                let Some(BlockEntity::Brushable(b)) = game.world.block_entities.get(&(3, 64, 5))
                else {
                    panic!("brushable block entity missing after first stroke");
                };
                assert!(
                    b.loot_table.is_none(),
                    "loot table should unpack on stroke 1"
                );
                assert!(b.item.is_some(), "unpacked loot item should be stored");
                assert_eq!(b.hit_direction, Some(1), "first face (Up) should latch");
            }
            game.world.game_time += 5;
        }

        assert!(
            level.brush_block(game, pos, Direction::Up, None, None),
            "tenth stroke should complete brushing"
        );
        let final_state = game
            .pack
            .assets
            .registry
            .state(game.world.block(pos[0], pos[1], pos[2]))
            .unwrap();
        assert_eq!(final_state.name, "minecraft:sand");
        let drops = level.item_entities(game).unwrap();
        assert_eq!(drops.len(), 1, "completed brush should drop the loot item");
        assert_eq!(
            game.inventory[game.selected].as_ref().unwrap().damage,
            initial_damage,
            "held brush must not wear"
        );
    });
}

#[test]
#[ignore = "daily"]
fn brush_block_refuses_invalid_targets_and_open_transactions() {
    use mod_api::HostTransaction;

    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level(game.dim.id()).unwrap();
        let stone_pos = [2, 64, 5];
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        assert_eq!(
            game.level_set_block(level, stone_pos, stone, BlockUpdateFlags::NONE),
            Ok(true)
        );
        assert!(!level.brush_block(game, stone_pos, Direction::Up, None, None));
        assert_eq!(game.world.block(2, 64, 5), stone);

        let pos = [3, 64, 5];
        let sand = game
            .pack
            .assets
            .registry
            .default_state("minecraft:suspicious_sand")
            .unwrap();
        assert_eq!(
            game.level_set_block(level, pos, sand, BlockUpdateFlags::NONE),
            Ok(true)
        );

        // Stale level, unloaded position, out-of-height position, and unknown player.
        let stale = LevelRef::new(WorldEpoch::new(u64::MAX), game.dim.key());
        assert!(!stale.brush_block(game, pos, Direction::Up, None, None));
        assert!(!level.brush_block(game, [16, 64, 0], Direction::Up, None, None));
        assert!(!level.brush_block(game, [3, 320, 5], Direction::Up, None, None));
        let epoch = game.native_lifecycle.epoch().unwrap();
        let bogus_player =
            mod_api::__private::game::player_ref(mod_api::EntityRef::new(epoch, 999), 999);
        assert!(!level.brush_block(game, pos, Direction::Up, Some(bogus_player), None));

        // Inside an open transaction: refused without mutating.
        let _: Result<(), ()> = game.transaction(|host, _| {
            assert!(!level.brush_block(host, pos, Direction::Up, None, None));
            Err(())
        });
        assert!(game.brushing.is_empty());

        // Removing the brushable block entity makes the block non-brushable.
        assert!(level.remove_block_entity(game, pos));
        assert!(!level.brush_block(game, pos, Direction::Up, None, None));
        assert!(game.brushing.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn brush_block_passes_explicit_player_and_detached_tool_to_loot_drops() {
    use horizon_client::containers::BlockEntity;
    use horizon_items::items::ItemStack;
    use mod_api::ItemKey;

    struct LootProbe(Arc<Mutex<Vec<(Option<u128>, Option<ItemKey>)>>>);

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for LootProbe {
        fn loot_drops(
            &self,
            _host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::LootDropsEvent<'_>,
        ) {
            self.0
                .lock()
                .unwrap()
                .push((event.context.player, event.context.tool.map(|s| s.item())));
        }
    }

    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::ZERO,
            )
            .unwrap(),
        );
        crate::game::native_entity_refs::tests::bind_local_player(game, 11, 123);
        let level = game.level(game.dim.id()).unwrap();
        let player = game.player(123).unwrap();
        let sand = game
            .pack
            .assets
            .registry
            .default_state("minecraft:suspicious_sand")
            .unwrap();
        let brush_key = mod_api::__private::item_key("minecraft:brush").unwrap();

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![mod_api::ModEntry::new(
            "brush_loot_probe",
            Box::new(LootProbe(Arc::clone(&seen))) as Box<dyn mod_api::Hooks>,
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            // 1. With explicit player and detached tool (distinct from held item).
            let pos_a = [3, 64, 5];
            assert_eq!(
                game.level_set_block(level, pos_a, sand, BlockUpdateFlags::NONE),
                Ok(true)
            );
            if let Some(BlockEntity::Brushable(b)) = game.world.block_entities.get_mut(&(3, 64, 5))
            {
                b.item = Some(ItemStack::new("minecraft:diamond", 1));
            }
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:stick", 1));
            let detached = mod_api::ItemStack::new(brush_key, 1).unwrap();
            for stroke in 0..10 {
                let done =
                    level.brush_block(game, pos_a, Direction::Up, Some(player), Some(&detached));
                assert_eq!(done, stroke == 9);
                game.world.game_time += 10;
            }

            // 2. Playerless and toolless.
            let pos_b = [4, 64, 5];
            assert_eq!(
                game.level_set_block(level, pos_b, sand, BlockUpdateFlags::NONE),
                Ok(true)
            );
            if let Some(BlockEntity::Brushable(b)) = game.world.block_entities.get_mut(&(4, 64, 5))
            {
                b.item = Some(ItemStack::new("minecraft:emerald", 1));
            }
            for stroke in 0..10 {
                let done = level.brush_block(game, pos_b, Direction::Up, None, None);
                assert_eq!(done, stroke == 9);
                game.world.game_time += 10;
            }
        });

        let seen = seen.lock().unwrap();
        assert_eq!(*seen, vec![(Some(123), Some(brush_key)), (None, None)]);
    });
}
