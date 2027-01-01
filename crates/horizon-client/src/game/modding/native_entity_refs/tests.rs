use horizon_client::{
    chunk::Chunk,
    lan::{Joined, NetConfig, PlayerSender, guest::Guest},
    mobs::Mob,
    motion::PlayerMotion,
};
use horizon_core::{geometry::Vec3, position::BlockPos};
use horizon_protocol::connection::Pipe;
use mod_api::{Authority, BlockUpdateFlags, LevelRef, WorldEpoch};
use std::sync::Arc;

/// Keep guest setup and calls together, preserving libtest identity and panic payloads.
pub(in crate::game) use horizon_guest_stack::run_on_guest_stack;

/// Resolve a fixture after registration or a late Parts reinstall from its loaded table.
pub(in crate::game) fn resolve_parts(game: &super::Game<'_>) -> Result<(), String> {
    crate::game::api_values::resolve_block_definitions(&game.pack.assets.registry)?;
    mod_api::__private::resolve_items(game.items().registry_order.iter().map(|id| &**id))
        .map_err(|errors| format!("fixture item keys refused: {errors:?}"))?;
    game.resolve_parts().map_err(|error| error.to_string())
}
use crate::game::api_values::TryIntoApi;
use mod_api::__private::game::*;
/// Isolate declarations and frozen registries without changing another test's resources.
pub(in crate::game) fn run_fresh_cases(name: &str, flag: &str, cases: &[&str]) -> bool {
    run_fresh_cases_at_once(name, flag, cases, 1)
}

/// [`run_fresh_cases`] with up to `at_once` children running together, for a test that runs
/// alone in its job (the wasm fixture's): each child still has its own process and folders.
pub(in crate::game) fn run_fresh_cases_at_once(
    name: &str,
    flag: &str,
    cases: &[&str],
    at_once: usize,
) -> bool {
    if std::env::var_os(flag).is_some() {
        return false;
    }
    let resources = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap())
        .canonicalize()
        .unwrap();
    let scratch_owner = tempfile::tempdir().unwrap();
    let target = scratch_owner.path();
    let run = |case: &str| {
        let scratch = target.join(format!("fresh-case-{case}"));
        std::fs::create_dir(&scratch).unwrap();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--include-ignored",
                "--exact",
                name,
                "--nocapture",
                "--test-threads=4",
            ])
            .current_dir(&scratch)
            .env(flag, case)
            .env("HORIZON_TEST_RESOURCES", &resources)
            .env("HORIZON_NO_AUDIO", "1")
            .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1");
        for key in [
            "HORIZON_HOME",
            "HORIZON_LAUNCHER_HOME",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_RUNTIME_DIR",
            "XDG_CACHE_HOME",
            "HORIZON_LAUNCHER_TRASH",
            "HORIZON_LAUNCHER_CLIPBOARD",
            "HORIZON_LAUNCHER_DESKTOP",
        ] {
            let home = scratch.join(key);
            std::fs::create_dir(&home).unwrap();
            command.env(key, home);
        }
        let output = output_within(&mut command, name, case);
        std::fs::remove_dir_all(scratch).unwrap();
        output
    };
    for group in cases.chunks(at_once.max(1)) {
        let run = &run;
        let outputs: Vec<_> = std::thread::scope(|scope| {
            let running: Vec<_> = group
                .iter()
                .map(|&case| scope.spawn(move || run(case)))
                .collect();
            running
                .into_iter()
                .map(|child| child.join().unwrap())
                .collect()
        });
        for (case, output) in group.iter().zip(outputs) {
            let stdout = String::from_utf8_lossy(&output.stdout);
            // The child's log, captured with this test's own output.
            print!("{stdout}");
            eprint!("{}", String::from_utf8_lossy(&output.stderr));
            assert!(output.status.success(), "{name}: {case}");
            assert!(
                ran_one_test(&stdout),
                "{name}: {case}: the child matched no test of that name"
            );
        }
    }
    true
}

/// The longest a fresh child may run: a hang in its startup or shutdown fails the parent
/// with the child killed, instead of waiting for the whole test run's own limit.
const FRESH_CASE_LIMIT: std::time::Duration = std::time::Duration::from_secs(900);

/// `command`'s output, killing the child if it outlives [`FRESH_CASE_LIMIT`].
fn output_within(
    command: &mut std::process::Command,
    name: &str,
    case: &str,
) -> std::process::Output {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let err = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let deadline = std::time::Instant::now() + FRESH_CASE_LIMIT;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{name}: {case}: the child did not finish within {FRESH_CASE_LIMIT:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    std::process::Output {
        status,
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
    }
}

/// Whether libtest's summary says exactly one test passed: `--exact` with a name no test
/// has runs nothing and still exits 0.
fn ran_one_test(stdout: &str) -> bool {
    stdout
        .lines()
        .any(|line| line.starts_with("test result: ok. 1 passed;"))
}

/// A child run with a name no test has fails the parent instead of passing vacuously.
#[test]
#[ignore = "daily"]
#[should_panic(expected = "matched no test of that name")]
fn a_fresh_case_whose_name_matches_no_test_fails() {
    run_fresh_cases(
        "game::native_entity_refs::tests::no_test_has_this_name",
        "HORIZON_NO_MATCH_CHILD",
        &["missing"],
    );
}

/// The parent runs and checks an isolated child; the child loads the Part fixtures' types.
pub(in crate::game) fn declared_part_root(name: &str) -> Option<std::path::PathBuf> {
    if run_fresh_cases(name, "HORIZON_DECLARED_PART_GAME_CHILD", &["valid"]) {
        return None;
    }
    let _mods = mod_platform::__private::part_tests::game_thread();
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let root = super::super::mods::content_root(&base, &Default::default())
        .unwrap()
        .prepared()
        .to_path_buf();
    // game_thread installs a small synthetic key table for API-only tests.
    // This fixture loads a real resource graph: resolve its complete keys first.
    let (registry, _) = horizon_world::level::data::load_registry_with_flags(&root).unwrap();
    let ids: std::collections::HashSet<_> = (0..registry.len())
        .map(|i| {
            registry
                .state(horizon_world::registry::BlockStateId(i as u32))
                .unwrap()
                .name
                .clone()
        })
        .collect();
    crate::game::api_values::register_game_keys(ids);
    Some(root)
}

pub(in crate::game) fn prepare_entity_ticking_neighborhood(
    game: &mut super::Game<'_>,
    center: horizon_core::position::ChunkPos,
) {
    for z in center.z - 2..=center.z + 2 {
        for x in center.x - 2..=center.x + 2 {
            if !game.world.chunks.contains_key(&(x, z)) {
                game.world
                    .chunks
                    .insert((x, z), Arc::new(Chunk::empty(x, z)));
                game.block_ticks
                    .add_empty_chunk(horizon_core::position::ChunkPos::new(x, z))
                    .unwrap();
            }
        }
    }
}

/// The chunks a join around the origin waits for, lit: the 7x7 around its spawn
/// (`PrepareSpawnTask`), wherever in the chunks beside the origin that is.
pub(in crate::game) fn load_join_area(game: &mut super::Game<'_>) {
    for x in -4..=4 {
        for z in -4..=4 {
            let here = game.world.chunks.get(&(x, z));
            let chunk = here.map_or_else(|| Chunk::empty(x, z), |chunk| Chunk::clone(chunk));
            game.streaming.insert_remote(&mut game.world, chunk);
        }
    }
}

/// Bind the fixture body's canonical identity, giving a fixture without a player a body,
/// before configuring its acting context.
pub(in crate::game) fn bind_local_player(game: &mut super::Game<'_>, id: u32, uuid: u128) {
    game.next_entity = game.next_entity.max(id);
    let motion = game.motion;
    let body = game
        .player
        .get_or_insert_with(|| PlayerMotion::new(motion, Vec3::ZERO).unwrap());
    body.entity_id = i32::try_from(id).expect("fixture entity ID fits the protocol");
    game.level.player_uuid = Some(horizon_client::lan::playerdata::uuid_ints(uuid));
    game.bind_local_player_residency();
    game.lan_acting_entity = Some(id);
    game.lan_acting_uuid = Some(uuid);
}

/// Install the server record backing a fixture's already configured acting body.
pub(in crate::game) fn bind_acting_guest(game: &mut super::Game<'_>) {
    use horizon_client::lan::hub::HubConfig;
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::atomic::{AtomicI32, AtomicUsize};
    let conn = game.lan_acting.unwrap();
    let id = game.lan_acting_entity.unwrap();
    let uuid = game.lan_acting_uuid.unwrap();
    let name = game.lan_acting_name.clone().unwrap();
    let at = game.player.as_ref().unwrap().position;
    game.next_entity = game.next_entity.max(id);
    game.lan_host(
        super::super::lan::LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        },
        NetConfig {
            listen: false,
            announce: false,
            lod_distance: 0,
            ..NetConfig::lan(0, String::new(), 2)
        },
        HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: game.dim.id().to_owned(),
            allow_flight: true,
            seed: 0,
            max_players: 2,
            integrated: true,
            levels: game.level_shapes.clone(),
            level_seeds: game.levels.runtime.seeds(),
        },
    )
    .unwrap();
    let (tx, _rx) = std::sync::mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn,
            uuid,
            name,
            properties: Vec::new(),
            info: ClientInformation::new(8),
            brand: String::new(),
            sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:1".parse().unwrap(),
            expected: false,
        },
        id as i32,
        [at.x, at.y, at.z],
        10,
    );
    guest.placed = true;
    game.lan.as_mut().unwrap().hub.guests.push(guest);
    game.reset_entity_residency();
}

pub(in crate::game) fn with_game(test: impl FnOnce(&mut super::Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    with_game_at(root, test);
}

pub(in crate::game) fn with_game_at(
    root: std::path::PathBuf,
    test: impl FnOnce(&mut super::Game<'_>),
) {
    with_game_role(
        root,
        super::super::execution_role::ExecutionRole::IntegratedServer,
        test,
    );
}

/// Keep a key that a test mod's `register` declared. The game fixture registers the
/// installed mods again (`register_game_keys`), and a key's slot is stable for the process,
/// so the repeat must declare the same key.
pub(in crate::game) fn record_key<K: Copy + PartialEq + std::fmt::Debug>(
    slot: &std::sync::OnceLock<K>,
    key: K,
) {
    assert_eq!(
        *slot.get_or_init(|| key),
        key,
        "a repeat registration declared another key"
    );
}

pub(in crate::game) fn with_client_game(test: impl FnOnce(&mut super::Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    with_game_role(
        root,
        super::super::execution_role::ExecutionRole::Client,
        test,
    );
}

#[test]
#[ignore = "daily"]
fn player_gaze_orders_visible_entities_and_stops_at_blocks() {
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 64.0, 2.5)).unwrap());
        bind_local_player(game, 11, 123);
        game.yaw = 0.0;
        game.pitch = 0.0;

        let kind = game.res.mob_types().get("minecraft:zombie").unwrap();
        for (id, z) in [(12, 8.5), (13, 4.5)] {
            game.mobs
                .push(Mob::new(id, kind.clone(), Vec3::new(4.5, 64.0, z), 0.0));
        }
        let player = game.player(123).unwrap();
        let hits = |game: &super::Game<'_>| {
            player
                .gaze_hits(game, 10.0)
                .unwrap()
                .into_iter()
                .map(|hit| hit.entity.id())
                .collect::<Vec<_>>()
        };
        assert_eq!(hits(game), [13, 12]);

        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(4, 65, 6, stone).unwrap();
        assert_eq!(hits(game), [13]);

        game.yaw = 180.0;
        assert!(player.gaze_hits(game, 2.0).unwrap().is_empty());
        assert!(player.gaze_hits(game, 4.0).is_none());
        assert!(player.gaze_hits(game, f64::NAN).is_none());
    });
}

/// Held while a test fixture loads the resources: two loads at once in one process share the mod platform's
/// phase (`PhaseGuard`'s "scoped phase returns to its declared destination" panicked on one of them).
pub(in crate::game) fn resource_load_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOAD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOAD.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(in crate::game) fn with_game_role(
    root: std::path::PathBuf,
    role: super::super::execution_role::ExecutionRole,
    test: impl FnOnce(&mut super::Game<'_>),
) {
    use super::super::{Audio, Game, Options, Progress, Settings, load_resources};

    // Parts registration replaces its metadata snapshot. Finish registration before
    // loading the resource graph, whose registry retains one immutable worker snapshot.
    let (registry, _) = horizon_world::level::data::load_registry_with_flags(&root).unwrap();
    let ids: std::collections::HashSet<_> = (0..registry.len())
        .map(|i| {
            registry
                .state(horizon_world::registry::BlockStateId(i as u32))
                .unwrap()
                .name
                .clone()
        })
        .collect();
    crate::game::api_values::register_game_keys(ids);
    // Rebuilding Parts replaces the entity-type lookup snapshot that content_root
    // completed. Publish the prepared registry order into this new fixture epoch.
    super::super::mods::register_iterated_registries(&root).unwrap();
    // Parts registration also clears particle keys. Restore the load-owned
    // providers as content_root does, rather than relying on a prior test.
    super::super::mods::resolve_particle_providers(
        &horizon_assets::resource_source::ResourceSource::directory(root.clone()),
    )
    .unwrap();
    let saves = tempfile::tempdir().unwrap();
    let settings = Settings::default();
    let loading = resource_load_lock();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        role,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    drop(loading);
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = role;
    options.game_dir = Some(saves.path().to_path_buf());
    let mut game = Game::new(
        &loaded.resources,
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
    game.reset_entity_residency();
    game.native_lifecycle
        .begin_open(Authority::IntegratedServer);

    // A game that opened its world resolves its parts; the harness stops
    // short of the open, so do it here for the by-state part table.
    resolve_parts(&game).unwrap();
    // The title's save folder is under the working directory: give each test its own, so a
    // test that saves leaves the checkout clean and parallel tests don't share files.
    game.save = Arc::new(horizon_client::save::SaveDir::new(
        saves.path().to_path_buf(),
        horizon_client::save::LevelShape::OVERWORLD,
    ));
    test(&mut game);
}

#[test]
#[ignore = "daily"]
fn typed_uuid_and_nbt_reads_follow_the_entity_level() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        // with_game prepares lifecycle, not world-open command registries.
        // execute in and summon must resolve real dimension and entity keys.
        game.build_registries();
        let words = [7, 0, 0, 3];
        let uuid = (7u128 << 96) | 3;
        // Harness commands use the console boundary; setting dedicated
        // options alone does not grant the command parser operator rights.
        assert!(game.as_console(|game| game.run_command(
            "execute in minecraft:the_nether run summon cow 8.5 70 8.5 {UUID:[I;7,0,0,3],NoAI:1b}"
        )));
        let original = game.dim;
        game.enter_command_level(super::super::Dim::Nether).unwrap();
        let id = *game
            .persist
            .uuids
            .iter()
            .find(|(_, value)| **value == words)
            .unwrap()
            .0;
        let entity = game.entity(id).unwrap();
        assert_eq!(game.entity_uuid(entity), Some(uuid));
        let nbt = game.entity_nbt(entity).unwrap();
        assert_eq!(
            nbt.get(&"NoAI".into()),
            Some(&horizon_core::nbt::Tag::Byte(1))
        );
        assert!(!nbt.contains_key(&"id".into()));
        game.enter_command_level(original).unwrap();
        assert_eq!(game.entity_nbt(entity), None);
        game.enter_command_level(super::super::Dim::Nether).unwrap();
        assert_eq!(game.entity_uuid(entity), Some(uuid));
        assert_eq!(game.entity_nbt(entity), Some(nbt));
        game.enter_command_level(original).unwrap();
        assert_eq!(game.dim, original);
    });
}

#[test]
#[ignore = "daily"]
fn a_saved_uuid_reads_without_a_writable_host_as_entity_uuid_gives_it() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.build_registries();
        let uuid = (9u128 << 96) | 5;
        assert!(
            game.as_console(|game| game.run_command("summon cow 8.5 70 8.5 {UUID:[I;9,0,0,5]}"))
        );
        let id = *game
            .persist
            .uuids
            .iter()
            .find(|(_, value)| **value == [9, 0, 0, 5])
            .unwrap()
            .0;
        let entity = game.entity(id).unwrap();
        // The read answers the saved UUID, the same one the writable read gives.
        assert_eq!(game.entity_known_uuid(entity), Some(uuid));
        assert_eq!(game.entity_uuid(entity), Some(uuid));
    });
}

include!("tests_block_parts.rs");
include!("tests_guest_and_entities.rs");
include!("tests_world_ops.rs");
include!("tests_client_and_pose.rs");
