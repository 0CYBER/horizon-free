fn open_idle_world<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
    name: &str,
    id: &str,
) -> (Game<'a>, std::path::PathBuf, Dim) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join(name);
    // A new world each run: nothing is in its region files yet.
    let _ = std::fs::remove_dir_all(&home);
    let world = home.join(format!("saves/{name}"));
    let mut game = open_game(resources, &root, &home, &world);
    let extra = idle_level(&mut game, id);
    (game, world, extra)
}

// Queue the stone chunk's save and keep the replacement block for the later write.
fn queue_stone_save(game: &mut Game<'_>, extra: Dim) -> horizon_world::registry::BlockStateId {
    game.enter_level(extra).unwrap();
    let _ = game
        .save
        .tables
        .get_or_init(|| Arc::new(horizon_client::save::SaveTables::new(&game.pack.assets)));
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    let gold = game
        .pack
        .assets
        .registry
        .default_state("minecraft:gold_block")
        .unwrap();
    let mut chunk = Chunk::with_layout(0, 0, game.world.shape.column());
    chunk.set(1, 70, 2, stone.0);
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    game.world.mark_dirty((0, 0));
    game.enter_level(Dim::Overworld).unwrap();
    game.levels.parked_mut(extra).unwrap().idle = IDLE_TICKS - 1;
    game.close_idle_levels().unwrap();
    assert!(
        game.levels.parked[&extra].closing,
        "the level is not on its way out"
    );
    gold
}

fn write_parked_chunk(
    game: &mut Game<'_>,
    extra: Dim,
    gold: horizon_world::registry::BlockStateId,
) {
    let changed = game
        .levels
        .parked_world_mut_of(extra.id())
        .expect("the parked level");
    let layout = changed.shape.column();
    let mut chunk = Chunk::with_layout(0, 0, layout);
    chunk.set(1, 70, 2, gold.0);
    changed.chunks.insert((0, 0), Arc::new(chunk));
    changed.mark_dirty((0, 0));
}

/// An idle close takes two passes: the one that reaches the idle limit only queues the
/// level's save and does not wait for the disk, and the level leaves memory once that save
/// is on it.
#[test]
#[ignore = "daily"]
fn an_idle_close_keeps_the_level_until_its_save_is_on_disk() {
    if isolated_level_case() {
        return;
    }
    let mut resources = None;
    let (mut game, world, extra) =
        open_idle_world(&mut resources, "idle-level-close", "idle:close");
    // A chunk of the extra level that only this level holds, and that nothing has written.
    game.enter_level(extra).unwrap();
    // The tables a save writes the heightmaps and block ticks with: nothing has decoded a
    // chunk of this level yet, so the save would write the chunk without them and the read
    // below would not find the block it holds.
    let _ = game
        .save
        .tables
        .get_or_init(|| Arc::new(horizon_client::save::SaveTables::new(&game.pack.assets)));
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    let mut chunk = Chunk::with_layout(0, 0, game.world.shape.column());
    chunk.set(1, 70, 2, stone.0);
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    game.world.mark_dirty((0, 0));
    game.enter_level(Dim::Overworld).unwrap();
    // Nobody is in it, and its idle count is one pass short of the limit.
    game.levels.parked_mut(extra).unwrap().idle = IDLE_TICKS - 1;
    game.close_idle_levels().unwrap();
    let parked = game
        .levels
        .parked
        .get(&extra)
        .expect("the level left memory on the pass that reached its idle limit");
    assert!(parked.closing, "the level is not on its way out");
    assert!(
        parked.world.chunks.contains_key(&(0, 0)),
        "the level's chunk left memory before its save"
    );
    // With its save on disk, the next pass ends the close.
    game.levels.parked[&extra].save.flush().unwrap();
    game.close_idle_levels().unwrap();
    assert!(
        !game.levels.parked.contains_key(&extra),
        "the level whose save was on disk stayed in memory"
    );
    let save = SaveDir::new(dimension_dir(&world, extra.id()), LevelShape::OVERWORLD);
    let read_back = save
        .load(0, 0, &game.pack.assets.registry, world_biomes!(game))
        .expect("the closed level's chunk is not in the region file");
    assert_eq!(
        read_back.block(1, 70, 2),
        stone,
        "the chunk on disk is not the one the level held"
    );
    unload_extra(&mut game, extra);
}

/// A ticket file that can't be written keeps its idle level open and the server running.
#[test]
#[ignore = "daily"]
fn an_idle_level_whose_tickets_cannot_be_saved_stays_open() {
    if isolated_level_case() {
        return;
    }
    let mut resources = None;
    let (mut game, world, extra) =
        open_idle_world(&mut resources, "idle-level-tickets", "idle:tickets");
    // A folder in the file's place can be neither read nor set aside.
    let file = horizon_client::save::dimension_dir(&world, extra.id())
        .join("data/horizon/mod_chunk_tickets.dat");
    std::fs::create_dir_all(&file).unwrap();
    game.levels.parked_mut(extra).unwrap().idle = IDLE_TICKS - 1;
    game.close_idle_levels().unwrap();
    let parked = &game.levels.parked[&extra];
    assert!(!parked.closing && parked.idle == 0);
    // Once the file can be written, the level closes.
    std::fs::remove_dir(&file).unwrap();
    game.levels.parked_mut(extra).unwrap().idle = IDLE_TICKS - 1;
    game.close_idle_levels().unwrap();
    assert!(game.levels.parked[&extra].closing);
    unload_extra(&mut game, extra);
}

/// A level whose close is queued is saved and closed in two passes, and something can still
/// reach it in between: a mod's raid, a forced chunk, another level's save hook. Such a
/// write cancels the close, so the level is not dropped with the save of the first pass, and
/// the write is saved when the level is saved again.
#[test]
#[ignore = "daily"]
fn a_write_while_an_idle_close_waits_keeps_the_level_for_its_save() {
    if isolated_level_case() {
        return;
    }
    let mut resources = None;
    let (mut game, world, extra) =
        open_idle_world(&mut resources, "idle-close-write", "idle:write");
    let gold = queue_stone_save(&mut game, extra);
    // What a mod's handle does: a change through the level's world, without entering it.
    write_parked_chunk(&mut game, extra, gold);
    assert!(
        !game.levels.parked[&extra].closing,
        "a write did not cancel the queued close"
    );
    // The pass that finds the first save done must not drop the level it was changed in.
    game.levels.parked[&extra].save.flush().unwrap();
    game.close_idle_levels().unwrap();
    assert!(
        game.levels.parked.contains_key(&extra),
        "the level was dropped with a write of its own unsaved"
    );
    // Saved again, and closed with it: the write is in the region file.
    game.close_parked_level(extra).unwrap();
    let save = SaveDir::new(dimension_dir(&world, extra.id()), LevelShape::OVERWORLD);
    let read_back = save
        .load(0, 0, &game.pack.assets.registry, world_biomes!(game))
        .expect("the closed level's chunk is not in the region file");
    assert_eq!(
        read_back.block(1, 70, 2),
        gold,
        "the write that cancelled the close was not saved"
    );
    unload_extra(&mut game, extra);
}

#[test]
#[ignore = "daily"]
fn rejected_terrain_keeps_the_level_parked_until_repaired() {
    use horizon_core::nbt::Tag;
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let home =
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("rejected-close");
    let world = home.join("saves/rejected-close");
    let mut resources = None;
    let mut game = open_game(&mut resources, &root, &home, &world);
    game.enter_level(Dim::Nether).unwrap();
    let registry = &game.pack.assets.registry.clone();
    let gold = registry.default_state("minecraft:gold_block").unwrap();
    for x in [0, 1] {
        let mut chunk = Chunk::with_layout(x, 0, game.world.shape.column());
        chunk.set(1, 70, 2, gold.0);
        if x == 1 {
            Arc::make_mut(chunk.saved.get_or_insert_default())
                .root
                .insert("example:bad".into(), Tag::End);
        }
        game.world.chunks.insert((x, 0), Arc::new(chunk));
        game.world.mark_dirty((x, 0));
    }
    game.enter_level(Dim::Overworld).unwrap();
    game.begin_closing_parked_level(Dim::Nether).unwrap();
    game.levels.parked[&Dim::Nether].save.flush().unwrap();
    let error = game.finish_closing_parked_level(Dim::Nether).unwrap_err();
    assert!(error.to_string().contains("region record 1,0"), "{error}");
    assert!(!game.levels.parked[&Dim::Nether].closing);
    let error = game.close_parked_level(Dim::Nether).unwrap_err();
    assert!(error.to_string().contains("region record 1,0"), "{error}");
    assert_eq!(game.dim, Dim::Overworld);
    let parked = game.levels.parked_world_mut_of(Dim::Nether.id()).unwrap();
    assert!(parked.modified.iter().any(|key| *key == (1, 0)));
    assert!(!parked.modified.iter().any(|key| *key == (0, 0)));
    Arc::make_mut(parked.chunks.get_mut(&(1, 0)).unwrap()).saved = None;
    game.close_parked_level(Dim::Nether).unwrap();
    assert!(!game.levels.parked.contains_key(&Dim::Nether));
    let save = SaveDir::new(
        horizon_client::save::dimension_dir(&world, Dim::Nether.id()),
        horizon_client::save::LevelShape::NETHER,
    );
    for x in [0, 1] {
        let chunk = save.load(x, 0, registry, world_biomes!(game)).unwrap();
        assert_eq!(chunk.block(1, 70, 2), gold);
    }
}

/// The same write can arrive inside the closing pass itself: the pass lists the levels to
/// drop before it saves the others (`close_idle_levels`), and a save hook of one of those
/// others can still write to a listed level through a parked accessor. The finish the pass
/// then runs for the level must see the cancelled close and leave the level parked, and
/// the write goes with the level's next save, not with the one already on disk.
#[test]
#[ignore = "daily"]
fn a_write_after_a_close_is_listed_keeps_the_level() {
    if isolated_level_case() {
        return;
    }
    let mut resources = None;
    let (mut game, world, extra) =
        open_idle_world(&mut resources, "idle-close-listed", "idle:listed");
    let gold = queue_stone_save(&mut game, extra);
    game.levels.parked[&extra].save.flush().unwrap();
    // The pass has the level in its drop list now, and another level's save hook writes to
    // it through its parked world before the pass reaches the drop.
    write_parked_chunk(&mut game, extra, gold);
    assert!(
        !game.levels.parked[&extra].closing,
        "a write did not cancel the queued close"
    );
    // What the pass does with its listing, made by hand: the finish must not drop the
    // level whose close the write cancelled.
    game.finish_closing_parked_level(extra).unwrap();
    assert!(
        game.levels.parked.contains_key(&extra),
        "the level was dropped with a write of its own unsaved"
    );
    // Closed for good, the write is in the region file.
    game.close_parked_level(extra).unwrap();
    let save = SaveDir::new(dimension_dir(&world, extra.id()), LevelShape::OVERWORLD);
    let read_back = save
        .load(0, 0, &game.pack.assets.registry, world_biomes!(game))
        .expect("the closed level's chunk is not in the region file");
    assert_eq!(
        read_back.block(1, 70, 2),
        gold,
        "the write that cancelled the close was not saved"
    );
    unload_extra(&mut game, extra);
}

/// The same, for a ticket rather than a chunk: a level a ticket came to is in use, and the
/// pass that would drop it after its queued save must leave it open.
#[test]
#[ignore = "daily"]
fn a_ticket_while_an_idle_close_waits_keeps_the_level() {
    if isolated_level_case() {
        return;
    }
    let mut resources = None;
    let (mut game, _world, extra) =
        open_idle_world(&mut resources, "idle-close-ticket", "idle:ticket");
    game.enter_level(extra).unwrap();
    game.enter_level(Dim::Overworld).unwrap();
    game.levels.parked_mut(extra).unwrap().idle = IDLE_TICKS - 1;
    game.close_idle_levels().unwrap();
    assert!(
        game.levels.parked[&extra].closing,
        "the level is not on its way out"
    );
    // A forced chunk, as another level's save hook leaves one (the ticket alone: the load is
    // left to the streaming that owns it).
    assert!(
        game.levels
            .parked_streaming_of_mut(extra.id())
            .expect("the parked level's streaming")
            .set_forced(0, 0, true),
        "the level's chunk is not forced"
    );
    game.levels.parked[&extra].save.flush().unwrap();
    game.close_idle_levels().unwrap();
    assert!(
        game.levels.parked.contains_key(&extra),
        "the level holding a ticket was dropped"
    );
    assert!(
        !game.levels.parked[&extra].closing,
        "the close is still queued for a level in use"
    );
    unload_extra(&mut game, extra);
}

struct LogCapture;
static LOGGED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

impl log::Log for LogCapture {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        LOGGED.lock().unwrap().push(record.args().to_string());
    }
    fn flush(&self) {}
}

/// 300 slow ticks in ten seconds log no Horizon slow-tick line, and the ring holds the last 256.
#[test]
#[ignore = "daily"]
fn slow_ticks_enter_the_ring_and_not_the_log() {
    use crate::game::{Audio, Options, Progress, Settings, load_resources};
    use horizon_client::server_perf::{ServerPerf, TickDetail, WorldCounts};
    log::set_logger(&LogCapture).expect("no other logger in this test run");
    log::set_max_level(log::LevelFilter::Info);
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    options.spikes = Some(0.0);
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
    game.build_registries();
    let mut perf = ServerPerf::new(0.0, 0.0);
    for i in 0..300 {
        let mut detail = None;
        let started = Instant::now();
        game.tick_server_spans(false, |timing| {
            detail = Some(TickDetail {
                cpu_ms: timing.cpu_ms,
                spans: timing.raw,
            });
        })
        .unwrap();
        let wall_ms = started.elapsed().as_secs_f32() * 1000.0;
        perf.tick(
            f64::from(i) / 30.0,
            wall_ms,
            detail,
            WorldCounts::default,
            Vec::new,
        );
    }
    let kept: Vec<u64> = perf.slow_records().map(|r| r.counter).collect();
    assert_eq!(kept, (45..=300).collect::<Vec<u64>>());
    let logged = LOGGED.lock().unwrap();
    assert!(
        logged.iter().all(|line| !line.contains("slow tick")),
        "{logged:?}"
    );
}

/// A game on a scratch world folder, the way `dedicated.rs` opens one
/// (`load_world` with an absolute folder).
fn open_game<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
    root: &std::path::Path,
    home: &std::path::Path,
    world: &std::path::Path,
) -> Game<'a> {
    open_game_limited(resources, root, home, world, None)
}

/// Nobody enters the Nether after restart. Its chunk must already be
/// resident when the server delivers the first level tick to the mod.
#[test]
#[ignore = "daily"]
fn saved_tickets_tick_the_nether_after_restart() {
    use mod_api::{
        Hooks, HostSide, LevelLoadEvent, LevelTickPostEvent, ModEntry, Registrar, ServerHost,
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const CASE: &str = "HORIZON_TICKET_RESTART";
    if crate::game::native_entity_refs::tests::run_fresh_cases(
        std::thread::current().name().unwrap(),
        CASE,
        &["forceload", "controller"],
    ) {
        return;
    }
    struct Probe {
        hold_once: AtomicBool,
        ticks: Arc<AtomicUsize>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Probe {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            r.register_ticket_controller("anchor", false);
        }
        fn level_load(&self, host: &mut dyn ServerHost, event: &mut LevelLoadEvent<'_>) {
            if event.dimension == Dim::Nether.id() && self.hold_once.swap(false, Ordering::SeqCst) {
                let level = host.level(event.dimension).unwrap();
                let chunk = level.chunk_ref(host, [0, 0]).unwrap();
                let controller = mod_api::TicketController::from_id("probe:anchor").unwrap();
                assert!(chunk.set_mod_forced(
                    host,
                    controller,
                    mod_api::TicketOwner::Block([8, 64, 8]),
                    true,
                    false,
                ));
            }
        }
        fn level_tick_post(&self, host: HostSide, event: &mut LevelTickPostEvent) {
            if let HostSide::Server(host) = host
                && event.level.dimension_id() == Dim::Nether.id()
                && host.chunk(event.level, [0, 0]).is_some()
            {
                self.ticks.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
    let case = std::env::var(CASE).unwrap();
    let ticks = Arc::new(AtomicUsize::new(0));
    let probe = Probe {
        hold_once: AtomicBool::new(case == "controller"),
        ticks: ticks.clone(),
    };
    let mods = vec![ModEntry::new("probe", Box::new(probe))].into();
    mod_platform::testing::with_mods(mods, || {
        let home = tempfile::tempdir().unwrap();
        let world = home.path().join("world");
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        {
            let mut resources = None;
            let mut game = open_game(&mut resources, &root, home.path(), &world);
            game.native_lifecycle
                .begin_open(mod_api::Authority::IntegratedServer);
            game.tick_world(true).unwrap();
            if case == "controller" {
                game.enter_level(Dim::Nether).unwrap();
                assert!(game.streaming.mod_tickets().holds((0, 0)));
                game.enter_level(Dim::Overworld).unwrap();
            } else {
                assert!(game.run_command("execute in minecraft:the_nether run forceload add 8 8"));
            }
            game.save_game().unwrap();
        }
        let mut resources = None;
        let mut game = open_game(&mut resources, &root, home.path(), &world);
        game.native_lifecycle
            .begin_open(mod_api::Authority::IntegratedServer);
        assert_eq!(game.dim, Dim::Overworld);
        let nether = &game.levels.parked[&Dim::Nether];
        assert_eq!(
            nether.streaming.commanded().contains(&(0, 0)),
            case == "forceload"
        );
        assert_eq!(
            nether.streaming.mod_tickets().holds((0, 0)),
            case == "controller"
        );
        game.prepare_levels().unwrap();
        ticks.store(0, Ordering::SeqCst);
        for _ in 0..3 {
            game.tick_server(false).unwrap();
        }
        let count = ticks.load(Ordering::SeqCst);
        eprintln!("{case}: restarted in Overworld, Nether (0,0) loaded on {count}/3 server ticks");
        assert_eq!(count, 3);
    });
}

/// `open_game` with the dedicated server's `max-world-size` set before the world loads.
fn open_game_limited<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
    root: &std::path::Path,
    home: &std::path::Path,
    world: &std::path::Path,
    max_world_size: Option<i32>,
) -> Game<'a> {
    use crate::game::{Audio, Options, Progress, Settings, load_resources};
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        Vec::new(),
        None,
        root,
        &settings,
        Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    // The game keeps a reference to its resources for the whole test.
    let resources = resources.insert(loaded.resources);
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.to_path_buf();
    options.game_dir = Some(home.to_path_buf());
    // A fixed name: no generated horizon-player.txt in the working directory.
    options.player_name = Some("H260".into());
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        resources,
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
    if let Some(limit) = max_world_size {
        game.levels.set_absolute_max_size(limit);
    }
    let folder = world.to_string_lossy().into_owned();
    game.load_world(
        crate::game::world_loading::WorldRequest::new(
            &folder,
            Some("h260"),
            Some(260),
            true,
            None,
            std::sync::Arc::new(crate::game::api_values::game_rule_registry()),
        )
        .unwrap(),
    )
    .unwrap();
    game
}

/// `RedstoneTorchBlock`'s `lit` at `p` in `world`.
fn torch_lit(game: &Game<'_>, world: &World, p: [i32; 3]) -> bool {
    let behaviours = game.res.behaviours();
    behaviours
        .table
        .bool(world.block(p[0], p[1], p[2]), behaviours.props.lit)
}

/// `LevelChunkTicks.schedule` for the tick that turns the torch at `p` off,
/// due at `trigger_tick` (`RedstoneTorchBlock`'s own is two ticks off, so
/// the deadline is given before the torch is placed: a block keeps the
/// first tick it holds).
fn schedule_torch_tick(
    game: &mut Game<'_>,
    p: [i32; 3],
    trigger_tick: i64,
) -> horizon_core::ticks::ScheduleResult {
    use horizon_core::{position::BlockPos, ticks::TickPriority};
    let state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:redstone_torch")
        .expect("a redstone torch");
    let block = game.res.behaviours().block(state);
    let now = game.world.game_time;
    game.block_ticks.schedule_block(
        now,
        BlockPos::new(p[0], p[1], p[2]),
        block,
        (trigger_tick - now) as i32,
        TickPriority::Normal,
    )
}

#[test]
#[ignore = "daily"]
fn vanished_staff_stream_both_centers_without_running_the_world() {
    use horizon_client::{lan::guest::SPECTATOR, ticket_levels::FULL};
    use mod_api::{PermissionNode, PermissionValueType};

    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.settings.render_distance = 2;
        game.settings.simulation_distance = 2;
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(13, |g| g.placed = false).unwrap();
        hub.update_guest(12, |g| {
            g.game_mode = 0;
            g.view_center = Some((50, 0));
        })
        .unwrap();
        let node = PermissionNode::new("staff-tools.vanish.see", PermissionValueType::Boolean);
        hub.set_node_hidden(12, Some(node));
        game.load_ticking_neighbourhood(0, 0);
        let torch = [8, 64, 8];
        let registry = &game.pack.assets.registry;
        for (y, name) in [
            (63, "minecraft:redstone_block"),
            (64, "minecraft:redstone_torch"),
        ] {
            game.world
                .set(8, y, 8, registry.default_state(name).unwrap())
                .unwrap();
        }
        game.world
            .chunks
            .mutate_chunk((0, 0), |chunk| Arc::make_mut(chunk).lit = true)
            .unwrap();
        let due = game.world.game_time;
        schedule_torch_tick(game, torch, due);
        game.update_chunk_tickets();
        game.tick_scheduled().unwrap();
        assert!(torch_lit(game, &game.world, torch));
        assert_eq!(queued_deadline(game, (0, 0), torch), Some(due));
        for x in [0, 50] {
            assert_eq!(game.tickets.loading_level(x, 0), FULL);
            assert!(!game.tickets.levels().block_ticking(x, 0));
            assert!(!game.tickets.levels().random_ticking(x, 0));
            assert!(!game.entity_ticking_area()(x * 16, 0));
        }

        // An active player overlapping the observer releases the due tick immediately.
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |g| g.placed = true)
            .unwrap();
        game.update_chunk_tickets();
        game.tick_scheduled().unwrap();
        assert!(!torch_lit(game, &game.world, torch));
        assert!(game.tickets.levels().entity_ticking(0, 0));
        assert!(!game.tickets.levels().entity_ticking(50, 0));

        // Moving away still streams the new view with normal spectator generation disabled.
        assert!(
            game.ui
                .rules
                .set_string("spectators_generate_chunks", "false")
        );
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(13, |g| g.game_mode = SPECTATOR).unwrap();
        hub.update_guest(12, |g| {
            g.game_mode = SPECTATOR;
            g.accept_move([-160.0, 64.0, 5.0]);
        })
        .unwrap();
        game.update_chunk_tickets();
        game.lan_update_streaming();
        assert!(game.streaming.extra.contains(&((-10, 0), 3)));
        assert!(game.streaming.extra.contains(&((50, 0), 3)));
        assert!(!game.streaming.extra.contains(&((0, 0), 3)));
        assert_eq!(game.tickets.loading_level(-10, 0), FULL);
        assert!(!game.tickets.levels().entity_ticking(-10, 0));
        assert!(!game.tickets.levels().block_ticking(0, 0));

        game.streaming.set_forced(-10, 0, true);
        game.tickets.add_portal((50, 0));
        game.update_chunk_tickets();
        assert!(game.tickets.levels().entity_ticking(-10, 0));
        assert!(game.tickets.levels().entity_ticking(50, 0));
    });
}

/// The game time the block tick at `p` in chunk `key` waits for.
fn queued_deadline(game: &Game<'_>, key: (i32, i32), p: [i32; 3]) -> Option<i64> {
    let at = horizon_core::position::BlockPos::new(p[0], p[1], p[2]);
    game.block_ticks
        .blocks
        .chunk(horizon_core::position::ChunkPos::new(key.0, key.1))
        .and_then(|ticks| {
            ticks
                .queued()
                .iter()
                .find(|t| t.pos == at)
                .map(|t| t.trigger_tick)
        })
}

/// A chunk as the level's own folder holds it, read the way its workers read one (the tables
/// that name `block_ticks` go in first, as `save::Persistent::load` does).
fn load_saved_chunk(
    game: &Game<'_>,
    save: &horizon_client::save::SaveDir,
    key: (i32, i32),
) -> Option<horizon_client::chunk::Chunk> {
    let _ = save
        .tables
        .get_or_init(|| Arc::new(horizon_client::save::SaveTables::new(&game.pack.assets)));
    save.load(
        key.0,
        key.1,
        &game.pack.assets.registry,
        world_biomes!(game),
    )
}

/// The block ticks a saved chunk holds, with the delays it was written with.
fn saved_block_ticks(
    game: &Game<'_>,
    save: &horizon_client::save::SaveDir,
    key: (i32, i32),
) -> Vec<(horizon_core::position::BlockPos, i32)> {
    load_saved_chunk(game, save, key)
        .and_then(|chunk| {
            chunk
                .saved
                .as_deref()
                .map(|saved| saved.block_ticks.iter().map(|t| (t.pos, t.delay)).collect())
        })
        .unwrap_or_default()
}

/// A level closed for being idle (300 ticks of `close_idle_levels`) comes
/// back with the scheduled block ticks its chunks were saved with, each at
/// its own deadline: the tick already due when the level was saved runs on
/// the first tick after the reopen, and the one still ahead runs at its own
/// game time, not one shifted by the ticks the level spent closed.
///
/// The chunk saves a tick as `triggerTick - gameTime`
/// (`LevelChunk.getTicksForSerialization`) and `startTickingChunk` unpacks
/// it at `gameTime + delay`, so the clock the level comes back at is what
/// the deadlines are read against - every level shares the server's
/// (`enter_level`).
#[test]
#[ignore = "daily"]
fn a_closed_idle_levels_scheduled_ticks_come_back_at_their_deadlines() {
    if isolated_level_case() {
        return;
    }
    use horizon_core::{position::ChunkPos, ticks::ScheduleResult};
    // Two standing torches on the power that turns them off: one tick is
    // already past when the level is saved, one is 400 ticks out.
    const DUE: [i32; 3] = [2, 64, 2];
    const AHEAD: [i32; 3] = [6, 64, 6];
    const TORCHES: [[i32; 3]; 2] = [DUE, AHEAD];
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("h18238");
    let world = home.join("saves/h18238");
    // A new world each run: the last run's levels are long closed.
    let _ = std::fs::remove_dir_all(&home);
    let mut resources = None;
    let mut game = open_game(&mut resources, &root, &home, &world);
    let extra = idle_level(&mut game, "idle:ticks");
    game.enter_level(extra).unwrap();
    // The tables a save writes `block_ticks` and the heightmaps with are the
    // streaming's: its chunk source (`save::Persistent::load`) installs them
    // on the first saved chunk it decodes, which the hand-made chunk below
    // stands in for.
    let _ = game
        .save
        .tables
        .get_or_init(|| Arc::new(horizon_client::save::SaveTables::new(&game.pack.assets)));
    // Its chunk (0, 0), made resident by hand as the streaming does, with
    // the tick container the scheduler needs before it takes a tick.
    let key = (0, 0);
    let mut chunk = horizon_client::chunk::Chunk::empty(key.0, key.1);
    chunk.lit = true;
    game.world.chunks.insert(key, Arc::new(chunk));
    let _ = game
        .block_ticks
        .add_empty_chunk(ChunkPos::new(key.0, key.1));
    for torch in TORCHES {
        // A redstone block under a standing torch is the signal that makes
        // its tick turn it off.
        assert!(game.run_command(&format!(
            "setblock {} {} {} minecraft:redstone_block",
            torch[0],
            torch[1] - 1,
            torch[2]
        )));
    }
    // The deadlines go in first: placing a lit torch on a signal schedules
    // the torch's own tick two ticks out, and a block keeps the first tick
    // it is given.
    let due = game.world.game_time + 40;
    let ahead = due + 360;
    assert_eq!(
        schedule_torch_tick(&mut game, DUE, due),
        ScheduleResult::Added
    );
    assert_eq!(
        schedule_torch_tick(&mut game, AHEAD, ahead),
        ScheduleResult::Added
    );
    for torch in TORCHES {
        assert!(game.run_command(&format!(
            "setblock {} {} {} minecraft:redstone_torch",
            torch[0], torch[1], torch[2]
        )));
        assert!(torch_lit(&game, &game.world, torch), "lit when placed");
    }
    assert_eq!(
        queued_deadline(&game, key, DUE),
        Some(due),
        "the torch kept the deadline it was given"
    );
    assert_eq!(queued_deadline(&game, key, AHEAD), Some(ahead));
    // The save writes a chunk it was told changed: these are unsaved.
    assert!(game.world.modified.contains(&key), "the chunk is unsaved");
    // Back in the Overworld: the extra level is parked with both ticks.
    let left = game.world.game_time;
    game.enter_level(Dim::Overworld).unwrap();
    // `close_idle_levels` closes a level left alone for 300 ticks
    // (`IDLE_TICKS`): the count is written out here, as the expectation it
    // is for the test. The chunk's ticket from the last `setblock` holds the
    // level for one tick before the count starts.
    const LEFT_ALONE: i64 = 1 + 300;
    for tick in 0..LEFT_ALONE {
        game.tick_server(false).unwrap();
        if tick == LEFT_ALONE / 2 {
            let parked = game
                .levels
                .parked
                .get(&extra)
                .expect("parked until it is idle");
            assert!(
                torch_lit(&game, &parked.world, DUE),
                "a parked level is not ticked: the due tick waits"
            );
        }
    }
    let closed_at = game.world.game_time;
    assert_eq!(closed_at, left + LEFT_ALONE, "one pass per tick");
    let closing = &game.levels.parked[&extra];
    assert!(closing.closing, "the 300th idle pass queues the save");
    closing.save.flush().unwrap();
    game.close_idle_levels().unwrap();
    assert!(
        !game.levels.parked.contains_key(&extra),
        "closed for being idle"
    );
    // What the close wrote, read from the level's own folder before the
    // level is opened again: the levels' deadlines are these.
    let extra_save = horizon_client::save::SaveDir::new(
        horizon_client::save::dimension_dir(&game.world_root, extra.id()),
        game.level_shapes.get(extra.id()),
    );
    let written = saved_block_ticks(&game, &extra_save, key);
    // The reopen: the level is built again from its save, and its chunk is
    // read back the way the level's workers read one.
    game.enter_level(extra).unwrap();
    let reopened_at = game.world.game_time;
    let mut chunk = load_saved_chunk(&game, &game.save, key).expect("the closed level's chunk");
    let saved = saved_block_ticks(&game, &game.save, key);
    let delay_of = |p: [i32; 3]| {
        let at = horizon_core::position::BlockPos::new(p[0], p[1], p[2]);
        saved.iter().find(|(pos, _)| *pos == at).map(|(_, d)| *d)
    };
    assert!(
        delay_of(DUE).is_some() && delay_of(AHEAD).is_some(),
        "the closed level kept both ticks: written {written:?}, read back {saved:?}, \
         closed at {closed_at}, reopened at {reopened_at}"
    );
    // Resident again, with the neighbours a ticking chunk needs, and the
    // ticket that makes the level tick it.
    chunk.lit = true;
    for dx in -1..=1 {
        for dz in -1..=1 {
            if (dx, dz) != (0, 0) {
                let at = (key.0 + dx, key.1 + dz);
                game.world.chunks.insert(
                    at,
                    Arc::new(horizon_client::chunk::Chunk::empty(at.0, at.1)),
                );
            }
        }
    }
    game.world.chunks.insert(key, Arc::new(chunk));
    assert!(
        game.streaming.set_forced(key.0, key.1, true),
        "the level's chunk loads again"
    );
    // The first tick back: the due tick's deadline is behind the clock the
    // level came back at, so it runs here and not on a later tick.
    game.tick_server(false).unwrap();
    assert_eq!(game.dim, extra, "the reopened level has the only ticket");
    assert!(
        !torch_lit(&game, &game.world, DUE),
        "the due tick ran on the first tick back: clock {}, its deadline {due}, closed at \
         {closed_at}, reopened at {reopened_at}, written {written:?}, read back {saved:?}",
        game.world.game_time
    );
    assert!(
        torch_lit(&game, &game.world, AHEAD),
        "the tick ahead waits for its own game time: clock {}, its deadline {ahead}, closed \
         at {closed_at}, reopened at {reopened_at}, written {written:?}, read back {saved:?}",
        game.world.game_time
    );
    // It runs at the game time it was due at, however many ticks the level
    // spent closed.
    while game.world.game_time < ahead {
        game.tick_server(false).unwrap();
        if game.world.game_time < ahead {
            assert!(
                torch_lit(&game, &game.world, AHEAD),
                "not before its deadline: {} < {ahead}, reopened at {reopened_at}, written \
                 {written:?}, read back {saved:?}",
                game.world.game_time
            );
        }
    }
    assert_eq!(game.world.game_time, ahead, "the deadline's own game time");
    assert!(
        !torch_lit(&game, &game.world, AHEAD),
        "the tick ahead ran at its deadline: written {written:?}, read back {saved:?}"
    );
    unload_extra(&mut game, extra);
}

fn copy_old_world(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_old_world(&entry.path(), &target);
        } else if entry.file_name() != "session.lock" {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Expected values from the official 26.3 dedicated server restarted on the
/// same world: each level's `world_border` SavedData is read when the level
/// is made, so the Overworld's saved border is in place for the first
/// command, and a first `/worldborder set` is not overwritten later.
#[test]
#[ignore = "daily"]
fn a_reopened_world_has_each_levels_saved_border_from_the_start() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("h260");
    let world = home.join("saves/h260");
    // A new world each run: a border saved by the last one would already be 50.
    let _ = std::fs::remove_dir_all(&home);
    {
        let mut resources = None;
        let mut game = open_game(&mut resources, &root, &home, &world);
        // A server ticks before it saves.
        game.tick_world(true).unwrap();
        assert!(game.run_command("worldborder set 50"));
        assert!(game.run_command("execute in minecraft:the_nether run worldborder set 100"));
        game.save_game().unwrap();
    }
    let mut resources = None;
    let mut game = open_game(&mut resources, &root, &home, &world);
    let mut failures = Vec::new();
    if game.border.size() != 50.0 {
        failures.push(format!("in place after the open: {}", game.border.size()));
    }
    assert!(game.run_command("worldborder set 70"));
    game.tick_world(true).unwrap();
    assert!(game.run_command("execute in minecraft:the_nether run worldborder get"));
    assert!(game.run_command("execute in minecraft:the_end run worldborder get"));
    assert_eq!(game.dim, Dim::Overworld);
    let sizes = (
        game.border.size(),
        game.levels.parked_border(Dim::Nether).map(|b| b.size()),
        game.levels.parked_border(Dim::End).map(|b| b.size()),
    );
    if sizes != (70.0, Some(100.0), Some(59_999_968.0)) {
        failures.push(format!("after the first set and a tick: {sizes:?}"));
    }
    assert!(failures.is_empty(), "reopened borders: {failures:#?}");
}

/// Added controls (H260, after the baseline): a new world, and a read and a
/// set before the first tick that survive a tick, a save and another reopen.
#[test]
#[ignore = "daily"]
fn reopened_borders_keep_through_a_tick_and_a_save_and_a_new_world_has_defaults() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let home =
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("h260-controls");
    // A new world each run, as the first open expects.
    let _ = std::fs::remove_dir_all(&home);
    let world = home.join("saves/h260");
    let sizes = |game: &mut Game<'_>| {
        assert!(game.run_command("execute in minecraft:overworld run worldborder get"));
        assert!(game.run_command("execute in minecraft:the_nether run worldborder get"));
        assert!(game.run_command("execute in minecraft:the_end run worldborder get"));
        let parked = |d| game.levels.parked_border(d).map(|b| b.size());
        let size = |d: Dim| {
            if game.dim == d {
                Some(game.border.size())
            } else {
                parked(d)
            }
        };
        (size(Dim::Overworld), size(Dim::Nether), size(Dim::End))
    };
    const DEFAULT: f64 = 59_999_968.0;
    let mut failures = Vec::new();
    {
        let mut resources = None;
        let mut game = open_game(&mut resources, &root, &home, &world);
        // A new world: every level at the default.
        if game.border.size() != DEFAULT {
            failures.push(format!("new world in place: {}", game.border.size()));
        }
        game.tick_world(true).unwrap();
        let got = sizes(&mut game);
        if got != (Some(DEFAULT), Some(DEFAULT), Some(DEFAULT)) {
            failures.push(format!("new world: {got:?}"));
        }
        assert!(game.run_command("worldborder set 50"));
        assert!(game.run_command("execute in minecraft:the_nether run worldborder set 100"));
        game.save_game().unwrap();
    }
    {
        let mut resources = None;
        let mut game = open_game(&mut resources, &root, &home, &world);
        // Before the first tick: the read, then the set.
        if game.border.size() != 50.0 {
            failures.push(format!("first read before a tick: {}", game.border.size()));
        }
        assert!(game.run_command("worldborder set 70"));
        if game.border.size() != 70.0 {
            failures.push(format!("first set before a tick: {}", game.border.size()));
        }
        game.tick_world(true).unwrap();
        let got = sizes(&mut game);
        if got != (Some(70.0), Some(100.0), Some(DEFAULT)) {
            failures.push(format!("after a tick: {got:?}"));
        }
        game.save_game().unwrap();
    }
    {
        let mut resources = None;
        let mut game = open_game(&mut resources, &root, &home, &world);
        let got = sizes(&mut game);
        if got != (Some(70.0), Some(100.0), Some(DEFAULT)) {
            failures.push(format!("after the save and another reopen: {got:?}"));
        }
        // Back to the default (#20634): the Overworld's saved file is rewritten with it.
        assert!(game.run_command("worldborder set 59999968"));
        game.tick_world(true).unwrap();
        game.save_game().unwrap();
    }
    {
        let mut resources = None;
        let mut game = open_game(&mut resources, &root, &home, &world);
        let got = sizes(&mut game);
        if got != (Some(DEFAULT), Some(100.0), Some(DEFAULT)) {
            failures.push(format!(
                "after a reset to the default and a reopen: {got:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "reopened borders: {failures:#?}");
}
