#[test]
fn levels_clear_empties_parked_and_heard_open() {
    let mut levels = Levels::default();
    levels.heard_open.push(Dim::Nether);
    assert!(!levels.heard_open.is_empty());
    levels.clear();
    assert!(levels.heard_open.is_empty());
    assert!(levels.parked.is_empty());
}

#[test]
#[ignore = "daily"]
fn prune_entity_memory_preserves_parked_dimension_state_and_prunes_dead_ids() {
    use crate::game::combat::PlayerCredit;
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_core::geometry::Vec3;

    let dir = tempfile::tempdir().unwrap();
    with_guests(|game| {
        game.world_root = dir.path().to_path_buf();
        game.enter_level(Dim::Nether).unwrap();
        let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        let parked_live_id = 7001;
        let dead_id = 7002;
        game.mobs
            .push(Mob::new(parked_live_id, cow, Vec3::ZERO, 0.0));
        game.died.insert(parked_live_id);
        game.love_cause.insert(parked_live_id, None);
        game.last_hurt_by_player
            .insert(parked_live_id, PlayerCredit(1));
        game.died.insert(dead_id);
        game.love_cause.insert(dead_id, None);
        game.last_hurt_by_player.insert(dead_id, PlayerCredit(2));

        // Park the Nether and run entity-memory pruning in the Overworld.
        game.enter_level(Dim::Overworld).unwrap();
        assert!(game.levels.parked.contains_key(&Dim::Nether));
        game.prune_entity_memory();

        assert!(
            game.died.contains(&parked_live_id),
            "died must keep live entities in parked dimensions"
        );
        assert!(
            game.love_cause.contains_key(&parked_live_id),
            "love_cause must keep live entities in parked dimensions"
        );
        assert!(
            game.last_hurt_by_player.contains_key(&parked_live_id),
            "last_hurt_by_player must keep live entities in parked dimensions"
        );
        assert!(
            !game.died.contains(&dead_id),
            "died must prune dead/absent entity IDs"
        );
        assert!(
            !game.love_cause.contains_key(&dead_id),
            "love_cause must prune dead/absent entity IDs"
        );
        assert!(
            !game.last_hurt_by_player.contains_key(&dead_id),
            "last_hurt_by_player must prune dead/absent entity IDs"
        );
    });
}

#[test]
#[ignore = "daily"]
fn provenance_parked_dimension_close_seals_block_and_entity_holders() {
    if isolated_level_case() {
        return;
    }
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_client::{containers::BlockEntity, items::ItemStack};
    use horizon_core::provenance::{
        AlertKind, Census, Held, Loaded, Location, Origin, Pass, Place, StackId,
    };

    let dir = tempfile::tempdir().unwrap();
    with_guests(|game| {
        let Loaded::Active(sink) =
            horizon_antidupe::load_from_server_toml("[antidupe]\nenabled=true\nlog=''", dir.path())
        else {
            panic!("ledger did not open");
        };
        game.world_root = dir.path().to_path_buf();
        game.save.set_provenance(true);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));
        let ids: Vec<_> = sink.reserve(2).map(StackId::from_raw).collect();
        let extra = idle_level(game, "idle:provenance");
        game.enter_level(extra).unwrap();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let chest_state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        game.world.set(2, 64, 2, chest_state).unwrap();
        let mut chest = BlockEntity::for_block("minecraft:chest").unwrap();
        let stack = |id| {
            let mut item = ItemStack::new("minecraft:diamond_sword", 1);
            item.stack_id = id;
            item
        };
        chest.slots_mut()[0] = Some(stack(ids[0]));
        game.world.block_entities.insert((2, 64, 2), chest);
        game.dropped.push(ItemEntity::new(
            71,
            stack(ids[1]),
            horizon_core::geometry::Vec3::new(4.5, 64.0, 4.5),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        ));
        game.enter_level(Dim::Overworld).unwrap();
        game.close_parked_level(extra).unwrap();
        assert!(!game.levels.parked.contains_key(&extra));
        unload_extra(game, extra);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");

        let held: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(slot, &id)| Held {
                at: Location::PlayerSlot {
                    player: 12,
                    slot: slot as u16,
                },
                id,
                item: "minecraft:diamond_sword".into(),
                count: 1,
                max: 1,
                origin: Origin::Kept,
            })
            .collect();
        sink.census(&Census {
            tick: 1,
            pass: Pass::Load,
            place: Place::Player(12),
            held: &held,
        });
        sink.alerts(&mut alerts);
        assert_eq!(alerts.len(), 2, "{alerts:?}");
        assert!(
            ids.iter().all(|id| alerts
                .iter()
                .any(|a| { matches!(a.kind, AlertKind::LocationCollision) && a.id.same_id(*id) })),
            "{alerts:?}"
        );
    });
}

/// A game on the prepared resources in `HORIZON_TEST_RESOURCES`, with no
/// world opened and commands allowed.
fn prepared_game<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> Game<'a> {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut game = crate::game::game_tests::tests::loaded_game(
        resources,
        root.clone(),
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    game
}

/// A client with no connection simulates nothing: its tick runs the
/// window lead only, so the world's time and entities stand still. The
/// authoritative ticks are a logical server's alone (`tick_server`).
#[test]
#[ignore = "daily"]
fn a_disconnected_clients_tick_runs_no_world() {
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        game.world.game_time = 41;
        game.spawn_primed_tnt(
            horizon_core::position::BlockPos::new(0, 64, 0),
            false,
            None,
            None,
        );
        let fuse = game.tnts[0].fuse;
        game.tick().unwrap();
        assert_eq!(game.world.game_time, 41);
        assert_eq!(game.tnts[0].fuse, fuse);
    });
}

/// `WorldBorderCommand.setSize` from `/worldborder add` with a time: the
/// new change lasts the ticks still running plus the argument
/// (`getLerpTime() + time`), where `/worldborder set` replaces it.
#[test]
#[ignore = "daily"]
fn worldborder_add_extends_a_change_in_flight() {
    let mut resources = None;
    let mut game = prepared_game(&mut resources);
    assert!(game.run_command("worldborder set 100 1000"));
    assert_eq!(game.border.remaining_ticks(), 1000);
    // Part way through the change, where the size is between its ends.
    for _ in 0..100 {
        game.border.tick();
    }
    assert_eq!(game.border.remaining_ticks(), 900);
    let from = game.border.size();
    assert!(from < 59_999_968.0 && from > 100.0);
    // The new change starts from that size and lasts the ticks still
    // running plus the argument, not just the argument.
    assert!(game.run_command("worldborder add -50 5s"));
    assert_eq!(game.border.target_size(), from - 50.0);
    assert_eq!(game.border.remaining_ticks(), 1000);
    // `set` starts over from the size the border has now.
    assert!(game.run_command("worldborder set 200 40"));
    assert_eq!(game.border.target_size(), 200.0);
    assert_eq!(game.border.remaining_ticks(), 40);
}

/// `MinecraftServer.createLevels`: `max-world-size` clamps the bounds of a border read from
/// the save, whatever its size, and keeps its size. Without a limit (the integrated server)
/// the border is as it was read.
#[test]
fn max_world_size_clamps_the_bounds_of_a_loaded_border() {
    use horizon_client::worldborder::WorldBorder;
    let mut levels = Levels::default();
    let wide = |size: f64, center: [f64; 2]| {
        let mut border = WorldBorder::default();
        border.set_center(center);
        border.set_size(size);
        WorldBorder::unpack(&border.pack())
    };
    let saved = wide(5000.0, [0.0, 0.0]);
    let unlimited = levels.limit_border(saved.clone());
    assert_eq!(unlimited, saved);
    assert_eq!(unlimited.bounds(), [-2500.0, -2500.0, 2500.0, 2500.0]);

    levels.set_absolute_max_size(1000);
    let limited = levels.limit_border(saved);
    assert_eq!(limited.absolute_max_size(), 1000);
    assert_eq!(limited.size(), 5000.0);
    assert_eq!(limited.bounds(), [-1000.0, -1000.0, 1000.0, 1000.0]);
    assert!(limited.contains(999.0, -999.0));
    assert!(!limited.contains(1000.0, 0.0));
    // The default border (a new level's) is as wide as the world: the limit is its edge.
    let default = levels.limit_border(WorldBorder::default());
    assert_eq!(default.bounds(), [-1000.0, -1000.0, 1000.0, 1000.0]);
    // Each side is clamped alone: centre 900, size 400 reaches 700..1100 in x and -200..200 in z.
    let off_centre = levels.limit_border(wide(400.0, [900.0, 0.0]));
    assert_eq!(off_centre.bounds(), [700.0, -200.0, 1000.0, 200.0]);
    // Clearing the levels (a world loads) keeps the server's setting.
    levels.clear();
    assert_eq!(
        levels
            .limit_border(WorldBorder::default())
            .absolute_max_size(),
        1000
    );
}

/// `max-world-size`, set before `load_world` as the dedicated start does: the border in place
/// and the parked ones are limited, and the limit alone writes no `world_border.dat` (vanilla
/// does not save it), while a changed border still does.
#[test]
#[ignore = "daily"]
fn max_world_size_limits_every_levels_border_and_is_not_saved() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("h4-02");
    let world = home.join("saves/h4-02");
    // A new world each run: a border saved by the last one would already be in the End.
    let _ = std::fs::remove_dir_all(&home);
    let saved = |dim: Dim| {
        horizon_client::save::dimension_dir(&world, dim.id())
            .join("data/minecraft/world_border.dat")
            .exists()
    };
    {
        let mut resources = None;
        let mut game = open_game_limited(&mut resources, &root, &home, &world, Some(1000));
        game.tick_world(true).unwrap();
        // A level is made when a command first runs in it; only the End's border changes.
        assert!(game.run_command("execute in minecraft:the_nether run worldborder get"));
        assert!(game.run_command("execute in minecraft:the_end run worldborder set 100"));
        assert_eq!(game.dim, Dim::Overworld);
        let limits = (
            game.border.absolute_max_size(),
            game.levels
                .parked_border(Dim::Nether)
                .map(|b| b.absolute_max_size()),
            game.levels
                .parked_border(Dim::End)
                .map(|b| b.absolute_max_size()),
        );
        assert_eq!(limits, (1000, Some(1000), Some(1000)));
        assert_eq!(game.border.bounds(), [-1000.0, -1000.0, 1000.0, 1000.0]);
        game.save_game().unwrap();
    }
    assert_eq!(
        (saved(Dim::Overworld), saved(Dim::Nether), saved(Dim::End)),
        (false, false, true)
    );
}

/// `ServerLevel.getWorldBorder`: `/worldborder` in one level leaves the others' alone.
#[test]
#[ignore = "daily"]
fn each_level_keeps_its_own_world_border() {
    let mut resources = None;
    let mut game = prepared_game(&mut resources);
    assert!(game.run_command("worldborder set 1000"));
    assert!(game.run_command("execute in minecraft:the_nether run worldborder set 100"));
    assert_eq!(game.dim, Dim::Overworld);
    assert_eq!(game.border.size(), 1000.0);
    let nether = game.levels.parked_border(Dim::Nether).unwrap();
    assert_eq!(nether.size(), 100.0);
}

/// `MinecraftServer.tickChildren` ticks every level, and `ServerLevel.tick` its border
/// first: a border moving in an extra level while the player is in the Overworld reaches its
/// size in the change's time, and its level is not closed for idling while it moves.
#[test]
#[ignore = "daily"]
fn a_border_keeps_moving_in_a_level_nobody_is_in() {
    if isolated_level_case() {
        return;
    }
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("h20686");
    let world = home.join("saves/h20686");
    let _ = std::fs::remove_dir_all(&home);
    let mut resources = None;
    let mut game = open_game(&mut resources, &root, &home, &world);
    let extra = idle_level(&mut game, "idle:border");
    // One second: 20 server ticks.
    assert!(game.run_command("execute in idle:border run worldborder set 100 1s"));
    assert_eq!(game.dim, Dim::Overworld);
    assert_eq!(game.levels_to_tick(), [Dim::Overworld]);
    // The extra level is one tick short of its idle limit.
    game.levels.parked_mut(extra).unwrap().idle = IDLE_TICKS - 1;
    for tick in 1..=20 {
        game.tick_server(false).unwrap();
        let level = game
            .levels
            .parked
            .get(&extra)
            .unwrap_or_else(|| panic!("the extra level closed at tick {tick}"));
        assert!(
            tick == 20 || !level.closing,
            "the extra level began closing at tick {tick}, its border still moving"
        );
    }
    let level = game.levels.parked_border(extra).unwrap();
    assert_eq!((level.size(), level.remaining_ticks()), (100.0, 0));
    unload_extra(&mut game, extra);
}

/// `Game::find_portals` asks every tick whether a palette of the level's chunks may hold a
/// portal (`PortalSections::any`). A level keeps its answers while another level ticks: its
/// unchanged chunks' palettes are not read again, though the other level has chunks at the
/// same x and z (a server ticks the Overworld and the Nether one after the other).
#[test]
#[ignore = "daily"]
fn a_level_keeps_its_portal_palettes_while_another_ticks() {
    let mut resources = None;
    let mut game = prepared_game(&mut resources);
    let columns = |game: &mut Game| {
        for x in 0..4 {
            for z in 0..4 {
                let chunk = horizon_client::chunk::Chunk::empty(x, z);
                game.world.chunks.insert((x, z), Arc::new(chunk));
            }
        }
    };
    // Asked as `level_may_hold_portal` asks, counting the palette entries read.
    let reads = |game: &mut Game| {
        let mut reads = 0;
        game.portals.level.sections.any(&game.world.chunks, |_| {
            reads += 1;
            false
        });
        reads
    };
    columns(&mut game);
    assert!(reads(&mut game) > 0, "the first ask reads the palettes");
    game.enter_level(Dim::Nether).unwrap();
    columns(&mut game);
    reads(&mut game);
    game.enter_level(Dim::Overworld).unwrap();
    assert_eq!(
        reads(&mut game),
        0,
        "the Overworld's palettes were read again"
    );
}

/// A reload changes the tags and block data a resting stand's phases read, which its key
/// does not cover: the stands of the levels not in place forget the key too.
#[test]
#[ignore = "daily"]
fn a_reload_clears_the_rest_keys_of_stands_in_a_parked_level() {
    use horizon_client::entities::{ArmorStand, StandRestKey};
    let mut resources = None;
    let mut game = prepared_game(&mut resources);
    game.enter_level(Dim::Nether).unwrap();
    let mut stand = ArmorStand::new(1, horizon_core::geometry::Vec3::ZERO, 0.0);
    stand.rest = Some(StandRestKey {
        position: [0; 3],
        velocity: [0; 3],
        on_ground: true,
        fire_ticks: 0,
        health: 0,
        fall_distance: 0,
        gravity: 0,
        support: stand.support,
        flags: [false; 7],
        blocks: game.world.region_stamp([0; 3], [1; 3]).unwrap(),
        border: [0; 4],
    });
    game.armor_stands.push(stand);
    game.enter_level(Dim::Overworld).unwrap();
    let rest = |game: &Game| {
        game.levels.parked[&Dim::Nether]
            .armor_stands
            .iter()
            .map(|s| s.rest.is_some())
            .collect::<Vec<_>>()
    };
    assert_eq!(rest(&game), [true]);
    game.forget_stand_rests();
    assert_eq!(rest(&game), [false]);
}

#[test]
#[ignore = "daily"]
fn section_answers_stay_with_their_level() {
    use crate::game::native_guest_turn_tests::with_guests;

    with_guests(|game| {
        let chunk = Chunk::with_layout(0, 0, game.world.shape.column());
        game.world.chunks.insert((0, 0), std::sync::Arc::new(chunk));
        // How many palette entries the three caches read of the level in place.
        let reads = |game: &mut Game<'_>| {
            let mut reads = 0;
            for cache in [
                &mut game.tick_scratch.sensing_sections,
                &mut game.tick_scratch.dripleaf_sections,
                &mut game.end.gateway_sections,
            ] {
                cache.any(&game.world.chunks, |_| {
                    reads += 1;
                    false
                });
            }
            reads
        };
        assert!(reads(game) > 0);
        game.enter_level(Dim::Nether).unwrap();
        reads(game);
        game.enter_level(Dim::Overworld).unwrap();
        assert_eq!(reads(game), 0, "another level's ask dropped these answers");
    });
}

/// Opening a world replaces the process-wide `Dim::all()` extras. Run each
/// fixture with its own table so a concurrent world load cannot remove its
/// level between the idle save and the first tick back.
fn isolated_level_case() -> bool {
    crate::game::native_entity_refs::tests::run_fresh_cases(
        std::thread::current().name().unwrap(),
        "HORIZON_IDLE_LEVEL_CHILD",
        &["alone"],
    )
}

/// An extra level that can idle-close and whose generator also works after a reopen.
fn idle_level(game: &mut Game<'_>, id: &str) -> Dim {
    let flat =
        mod_api::RuntimeLevel::new("minecraft:overworld", mod_api::RuntimeGenerator::Flat, 1);
    game.levels.runtime.queue_open("idle", id, flat).unwrap();
    game.apply_runtime_levels();
    Dim::extra(id).expect("extra level opened")
}

fn unload_extra(game: &mut Game<'_>, dim: Dim) {
    game.levels.runtime.queue_unload(dim.id()).unwrap();
    game.apply_runtime_levels();
    assert!(!game.runtime_level_is_open(dim.id()));
}

/// A guest leaves the Nether with work in flight. Its columns and proto
/// chunks go away during pause, not the level or its mod state. Returning
/// loads the saved edit and the only level closes are the final ones.
#[test]
#[ignore = "daily"]
fn parked_built_ins_drain_during_pause_and_reopen_no_levels() {
    if isolated_level_case() {
        return;
    }
    use crate::game::view_pass::tests::host_a_viewer;
    use mod_api::{Hooks, LevelLoadEvent, LevelUnloadEvent, ModEntry, ServerHost};
    use std::sync::Mutex;

    struct Log(Arc<Mutex<Vec<(bool, String)>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Log {
        fn level_load(&self, _: &mut dyn ServerHost, event: &mut LevelLoadEvent<'_>) {
            self.0
                .lock()
                .unwrap()
                .push((true, event.dimension.to_owned()));
        }
        fn level_unload(&self, _: &mut dyn ServerHost, event: &mut LevelUnloadEvent<'_>) {
            self.0
                .lock()
                .unwrap()
                .push((false, event.dimension.to_owned()));
        }
    }

    let events = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new("visit", Box::new(Log(events.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        let home = tempfile::tempdir().unwrap();
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = open_game(
            &mut resources,
            &root,
            home.path(),
            &home.path().join("world"),
        );
        game.settings.render_distance = 2;
        let _rx = host_a_viewer(&mut game);
        let move_guest = |game: &mut Game<'_>, dim: Dim| {
            game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                guest.dimension = dim.id().into();
            });
        };
        let visit = |game: &mut Game<'_>| {
            move_guest(game, Dim::Nether);
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                game.tick_server(false).unwrap();
                assert_eq!(game.dim, Dim::Nether);
                if game.streaming.is_lit(0, 0) {
                    break;
                }
                assert!(Instant::now() < deadline, "Nether did not stream");
                game.streaming.wait(Duration::from_millis(5));
            }
        };
        visit(&mut game);
        let gold = game
            .pack
            .assets
            .registry
            .default_state("minecraft:gold_block")
            .unwrap();
        game.world.set(1, 70, 2, gold).unwrap();
        game.enter_level(Dim::End).unwrap();
        game.enter_level(Dim::Overworld).unwrap();
        move_guest(&mut game, Dim::Overworld);
        let before = game.world.game_time;
        for _ in 0..=300 {
            game.tick_server(true).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let nether = game.levels.parked.get_mut(&Dim::Nether).unwrap();
            if !nether.streaming.has_parked_work(&nether.world) {
                break;
            }
            assert!(Instant::now() < deadline, "parked work did not drain");
            nether.streaming.wait(Duration::from_millis(5));
            game.tick_server(true).unwrap();
        }
        assert_eq!(game.world.game_time, before);
        let opened = [Dim::Overworld, Dim::Nether, Dim::End].map(|dim| (true, dim.id().to_owned()));
        assert_eq!(*events.lock().unwrap(), opened);
        for dim in [Dim::Nether, Dim::End] {
            let parked = &game.levels.parked[&dim];
            assert!(!parked.closing);
            assert!(parked.world.chunks.is_empty());
            let memory = parked.streaming.proto_census();
            assert_eq!((memory.protos, memory.light_views), (0, 0));
        }
        visit(&mut game);
        assert_eq!(game.world.block(1, 70, 2), gold);
        assert_eq!(*events.lock().unwrap(), opened);
        game.finish_server_save(false).unwrap();
        let closed =
            [Dim::Overworld, Dim::Nether, Dim::End].map(|dim| (false, dim.id().to_owned()));
        assert_eq!(*events.lock().unwrap(), [opened, closed].concat());
    });
}

/// `ChunkMap.tick` skips processUnloads with noSave: no save and no lost
/// edits, even if the empty level stays parked beyond the old idle limit.
#[test]
#[ignore = "daily"]
fn parked_built_ins_wait_for_save_on_before_unloading() {
    if isolated_level_case() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut resources = None;
    let (mut game, _alice, _bob) = commands::server_with_two_operators(dir.path(), &mut resources);
    game.settings.render_distance = 2;
    let lists = game.server_lists.clone().unwrap();
    assert!(crate::game::dedicated::set_auto_save(&lists, false));
    game.enter_level(Dim::Nether).unwrap();
    let key = (0, 0);
    let chunk = horizon_client::chunk::Chunk::with_layout(0, 0, game.world.shape.column());
    game.world.chunks.insert(key, Arc::new(chunk));
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    game.world.set(1, 70, 2, stone).unwrap();
    let save = game.save.clone();
    let _ = save
        .tables
        .get_or_init(|| Arc::new(horizon_client::save::SaveTables::new(&game.pack.assets)));
    game.enter_level(Dim::Overworld).unwrap();
    for _ in 0..=300 {
        game.tick_server(true).unwrap();
    }
    save.flush().unwrap();
    assert!(save.raw_chunk(0, 0).is_none());
    assert_eq!(
        game.levels.parked[&Dim::Nether].world.block(1, 70, 2),
        stone
    );
    assert!(crate::game::dedicated::set_auto_save(&lists, true));
    for _ in 0..10 {
        game.tick_server(true).unwrap();
    }
    assert!(game.levels.parked[&Dim::Nether].world.chunks.is_empty());
    save.flush().unwrap();
    assert_eq!(
        load_saved_chunk(&game, &save, key).unwrap().block(1, 70, 2),
        stone
    );
}

#[test]
#[ignore = "daily"]
fn opting_out_releases_a_parked_farm_without_discarding_the_fake() {
    if isolated_level_case() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut resources = None;
    let (mut game, _alice, _bob) = commands::server_with_two_operators(dir.path(), &mut resources);
    game.enter_level(Dim::Nether).unwrap();
    let level = game.level(Dim::Nether.id()).unwrap();
    let bot = game.fake_player(level, 901, "farm").unwrap();
    let mut flags = mod_api::FakePlayerPresence::default();
    flags.chunk_tickets = true;
    let chunk = horizon_client::chunk::Chunk::with_layout(0, 0, game.world.shape.column());
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    game.player_set_fake_presence(bot, flags).unwrap();
    game.enter_level(Dim::Overworld).unwrap();
    assert!(game.levels_to_tick().contains(&Dim::Nether));
    assert_eq!(
        game.player_set_fake_presence(bot, Default::default()),
        Err(mod_api::ActionRefused::Stale)
    );
    game.enter_level(Dim::Nether).unwrap();
    assert_eq!(
        game.player_set_fake_presence(bot, Default::default()),
        Ok(flags)
    );
    game.enter_level(Dim::Overworld).unwrap();
    assert!(!game.levels_to_tick().contains(&Dim::Nether));
    for _ in 0..10 {
        game.tick_server(true).unwrap();
    }
    assert!(game.levels.parked[&Dim::Nether].world.chunks.is_empty());
    game.enter_level(Dim::Nether).unwrap();
    assert_eq!(game.fake_player(level, 901, "farm"), Some(bot));
}

#[test]
#[ignore = "daily"]
fn parked_built_ins_release_a_pregen_cancelled_in_another_level() {
    if isolated_level_case() {
        return;
    }
    use horizon_client::command::vanilla;
    let dir = tempfile::tempdir().unwrap();
    let mut resources = None;
    let (mut game, _alice, _bob) = commands::server_with_two_operators(dir.path(), &mut resources);
    vanilla::set_horizon_commands(true);
    let _ = horizon_pregen_runner::register();
    game.ui.dispatcher = crate::game::chat::SessionDispatcher(Arc::new(
        vanilla::session_dispatcher(&game.level.rule_registry, &game.level.enabled_features),
    ));
    game.enter_level(Dim::Nether).unwrap();
    let chunk = horizon_client::chunk::Chunk::with_layout(0, 0, game.world.shape.column());
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    assert!(game.run_command("pregen start 16 square 0 0"));
    game.tick_pregen();
    game.enter_level(Dim::Overworld).unwrap();
    assert!(game.levels_to_tick().contains(&Dim::Nether));
    assert!(game.run_command("pregen cancel"));
    for _ in 0..10 {
        game.tick_server(true).unwrap();
    }
    let parked = &game.levels.parked[&Dim::Nether];
    assert!(parked.world.chunks.is_empty());
    assert!(!parked.streaming.has_parked_work(&parked.world));
}

#[test]
#[ignore = "daily"]
fn parked_built_ins_expire_gateway_tickets_only_on_running_ticks() {
    if isolated_level_case() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut resources = None;
    let (mut game, _alice, _bob) = commands::server_with_two_operators(dir.path(), &mut resources);
    game.enter_level(Dim::End).unwrap();
    let key = (0, 0);
    game.end.travel.tickets.push((key, 2));
    game.keep_gateway_destinations();
    game.enter_level(Dim::Overworld).unwrap();
    game.tick_server(true).unwrap();
    assert_eq!(game.levels.parked[&Dim::End].gateways.tickets, [(key, 1)]);
    assert_eq!(game.levels.parked[&Dim::End].gateways.areas, [key]);
    game.tick_server(false).unwrap();
    let parked = &game.levels.parked[&Dim::End];
    assert!(parked.gateways.tickets.is_empty());
    assert!(parked.gateways.areas.is_empty());
    assert!(!game.levels_to_tick().contains(&Dim::End));
}

/// `PrepareSpawnTask.Ready.keepAlive`'s ticket outlives the player's stay in the level: the
/// 7x7 around its chunk stays streamed without ticking the level until
/// it is gone (`TicketType.PLAYER_SPAWN`, 20 counted ticks).
#[test]
#[ignore = "daily"]
fn a_player_spawn_ticket_streams_its_level_without_ticking_it() {
    if isolated_level_case() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut resources = None;
    let (mut game, _alice, _bob) = commands::server_with_two_operators(dir.path(), &mut resources);
    game.enter_level(Dim::Nether).unwrap();
    assert!(game.spawn_ticket_areas().is_empty());
    game.enter_level(Dim::Overworld).unwrap();
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(1, |g| {
            g.dimension = Dim::Nether.id().into();
            g.placed = false;
        })
        .unwrap();
    game.keep_player_spawn_loaded(1);
    assert!(!game.player_spawn_ticket_holds(Dim::Nether));

    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(1, |g| g.placed = true)
        .unwrap();
    game.keep_player_spawn_loaded(1);
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(1, |g| g.dimension = Dim::Overworld.id().into())
        .unwrap();
    assert!(game.needs_view_pass(Dim::Nether));
    assert!(!game.levels_to_tick().contains(&Dim::Nether));
    game.run_view_passes(&[Dim::Overworld], false).unwrap();
    assert_eq!(game.dim, Dim::Nether);
    assert_eq!(game.spawn_ticket_areas(), [((0, 0), 2)]);
    assert_eq!(game.tickets.loading_level(0, 0), 30);
    for _ in 0..20 {
        game.tickets.tick_portal(|_| true);
    }
    game.enter_level(Dim::Overworld).unwrap();
    assert!(game.needs_view_pass(Dim::Nether));
    assert!(!game.levels_to_tick().contains(&Dim::Nether));
    game.enter_level(Dim::Nether).unwrap();
    game.tickets.tick_portal(|_| true);
    assert!(game.spawn_ticket_areas().is_empty());
    game.enter_level(Dim::Overworld).unwrap();
    assert!(!game.levels_to_tick().contains(&Dim::Nether));
    assert!(!game.needs_view_pass(Dim::Nether));
}

/// A `PLAYER_SPAWN` ticket whose chunks cannot generate still counts its 20 ticks down, and
/// lets its level go.
#[test]
#[ignore = "daily"]
fn a_player_spawn_ticket_ends_when_its_chunks_fail_to_generate() {
    use horizon_client::streaming::{ChunkGenerator, Proto};

    struct Fails;
    impl ChunkGenerator for Fails {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
            Box::new(())
        }
        fn generated(&self, _: &Proto) -> bool {
            false
        }
        fn finish(&self, _: Proto) -> Chunk {
            unreachable!("no column was generated")
        }
    }

    if isolated_level_case() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut resources = None;
    let (mut game, _alice, _bob) = commands::server_with_two_operators(dir.path(), &mut resources);
    game.enter_level(Dim::Nether).unwrap();
    game.streaming = Streaming::new(std::sync::Arc::new(Fails), game.worker_context(), 1);
    game.tickets.add_player_spawn((100, 100));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut passes = 0;
    while game.needs_view_pass(Dim::Nether) {
        assert!(
            std::time::Instant::now() < deadline,
            "the ticket never ended"
        );
        game.run_view_passes(&[Dim::Overworld], true).unwrap();
        game.streaming.wait(std::time::Duration::from_millis(1));
        passes += 1;
    }
    assert!(passes > 20, "ended after {passes} passes");
    assert!(!game.world.chunks.contains_key(&(100, 100)));
}

#[test]
#[ignore = "daily"]
fn parked_built_ins_keep_dirty_chunks_when_the_save_is_refused() {
    if isolated_level_case() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut resources = None;
    let (mut game, _alice, _bob) = commands::server_with_two_operators(dir.path(), &mut resources);
    game.enter_level(Dim::Nether).unwrap();
    let key = (0, 0);
    for x in 0..=1 {
        let chunk = horizon_client::chunk::Chunk::with_layout(x, 0, game.world.shape.column());
        game.world.chunks.insert((x, 0), Arc::new(chunk));
    }
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    game.world.set(1, 70, 2, stone).unwrap();
    let save = game.save.clone();
    let _ = save
        .tables
        .get_or_init(|| Arc::new(horizon_client::save::SaveTables::new(&game.pack.assets)));

    // Fill the pack portion in one pass, then exhaust the last placeholder.
    let full = {
        let names: Vec<_> = (0..u16::MAX).map(|i| format!("test:b{i}")).collect();
        game.res.biomes().with_packs(
            names
                .iter()
                .map(|name| (name.as_str(), &serde_json::Value::Null)),
        )
    };
    full.saved_id("gone:last");
    full.saved_id("gone:overflow");
    assert!(full.ensure_saveable().is_err());
    let valid = game.world_biomes.replace(Arc::new(full));
    assert!(game.save_level(false).is_err());
    assert!(game.world.modified.contains(&key));

    game.enter_level(Dim::Overworld).unwrap();
    for _ in 0..10 {
        game.tick_server(true).unwrap();
    }
    let parked = &game.levels.parked[&Dim::Nether];
    assert_eq!(parked.world.block(1, 70, 2), stone);
    assert!(parked.world.modified.contains(&key));
    assert!(!parked.world.chunks.contains_key(&(1, 0)), "clean column");
    assert!(save.raw_chunk(0, 0).is_none());

    // The table itself is permanently exhausted. Supply the original
    // healthy table to exercise the retry, this time in the active pass.
    game.world_biomes = valid;
    game.enter_level(Dim::Nether).unwrap();
    for _ in 0..10 {
        game.update_world();
    }
    assert!(!game.world.chunks.contains_key(&key));
    assert!(!game.world.modified.contains(&key));
    save.flush().unwrap();
    assert_eq!(
        load_saved_chunk(&game, &save, key).unwrap().block(1, 70, 2),
        stone
    );
}
