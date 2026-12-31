use super::*;

#[test]
fn graceful_stop_survives_a_saturated_console_and_is_sent_once() {
    let (sender, engine) = mpsc::sync_channel(1);
    sender.try_send("save-all".to_owned()).unwrap();
    let mut stdin = EngineWriter {
        sender: Some(sender),
        ..EngineWriter::default()
    };
    stdin.request_stop();
    stdin.try_send_stop();
    stdin.request_stop();
    stdin.try_send_stop();
    assert_eq!(engine.try_recv().unwrap(), "save-all");
    stdin.try_send_stop();
    assert_eq!(engine.try_recv().unwrap(), "stop");
    stdin.try_send_stop();
    assert_eq!(engine.try_recv(), Err(mpsc::TryRecvError::Empty));
}

#[test]
fn only_a_second_signal_forces_shutdown_while_saving() {
    assert!(!force_stop_requested(false, 1));
    assert!(!force_stop_requested(true, 0));
    assert!(force_stop_requested(true, 1));
    assert!(!force_stop_requested(false, 2));
}

/// While the supervisor waits to restart a crashed game, `stop` typed at the console ends the
/// server at once instead of reaching the next game.
#[test]
fn a_stop_typed_while_a_crashed_game_waits_to_restart_ends_the_server() {
    let shared = Shared::with_install(&std::env::temp_dir(), None);
    let force_stop = AtomicBool::new(false);
    let (tx, console) = mpsc::channel();
    tx.send("say hello".to_owned()).unwrap();
    assert!(wait_restart(
        &shared,
        &console,
        &force_stop,
        Duration::from_millis(1)
    ));
    tx.send("/stop".to_owned()).unwrap();
    let asked = Instant::now();
    assert!(!wait_restart(&shared, &console, &force_stop, MAX_BACKOFF));
    assert!(asked.elapsed() < Duration::from_secs(10));
    // One that comes just as the wait is over counts too.
    tx.send("stop".to_owned()).unwrap();
    assert!(!wait_restart(
        &shared,
        &console,
        &force_stop,
        Duration::ZERO
    ));
}

/// A backup refused during a restart is tried at the next tick, not after
/// another whole interval; an ordinary failure waits the interval out.
#[test]
fn a_restart_refusal_retries_the_automatic_backup_at_the_next_tick() {
    let now = Instant::now();
    let every = Duration::from_secs(6 * 60 * 60);
    let tick = now + Duration::from_secs(30);
    let last = (now, Duration::ZERO);
    assert!(!backup_due(last, every, false, tick));
    assert!(backup_due(last, every, false, now + every));
    assert!(backup_due(last, every, true, tick));
}

/// The interval runs across restarts of the server: what counts is the age of the newest
/// automatic backup, and a server without one gets it at the first tick.
#[test]
fn the_backup_interval_goes_on_after_the_server_was_ended() {
    let now = Instant::now();
    let every = Duration::from_secs(6 * 60 * 60);
    let hours = |n: u64| Duration::from_secs(n * 60 * 60);
    assert!(!backup_due((now, hours(2)), every, false, now + hours(3)));
    assert!(backup_due((now, hours(2)), every, false, now + hours(4)));
    assert!(backup_due((now, Duration::MAX), every, false, now));
}

/// A restore asked for while the game is stopped is done before the next start (the loop's
/// head runs `apply_queued`), not left queued for some later restart.
#[test]
#[ignore = "daily"]
fn a_queued_restore_is_done_before_the_next_start() {
    let dir = std::env::temp_dir().join(format!("horizon-server-queued-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let config = Config::default();
    let world = dir.join("world");
    std::fs::create_dir_all(&world).unwrap();
    std::fs::write(world.join("level.dat"), b"before").unwrap();
    std::fs::write(dir.join("server.toml"), config::TEMPLATE).unwrap();
    let name = backup::file_name(std::time::SystemTime::now(), None).unwrap();
    backup::create(&dir, &config, &name).unwrap();
    std::fs::write(world.join("level.dat"), b"after").unwrap();
    let shared = Shared::new(&dir);
    let backups = backup::checked_directory(&dir, &config).unwrap().unwrap();
    *shared.restore.lock().unwrap() = Some(crate::api::PendingRestore {
        name,
        dimension: None,
        backups,
    });
    shared.restart.store(true, Ordering::SeqCst);
    assert!(apply_queued(&shared, &dir, &config).is_none());
    assert!(
        !shared.restart.load(Ordering::SeqCst),
        "this start serves it"
    );
    assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), b"before");
    assert!(shared.restore.lock().unwrap().is_none(), "no longer queued");
    // Nothing queued: nothing done.
    std::fs::write(world.join("level.dat"), b"again").unwrap();
    assert!(apply_queued(&shared, &dir, &config).is_none());
    assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), b"again");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_queued_restore_keeps_the_folder_chosen_when_accepted() {
    let root = std::env::temp_dir().join(format!(
        "horizon-server-queued-folder-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("server");
    let world = dir.join("world");
    std::fs::create_dir_all(&world).unwrap();
    let mut first = Config::default();
    first.backups.path = "archive-a".into();
    let t = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_792_000_700);
    let name = backup::file_name(t, Some("requested")).unwrap();
    std::fs::write(world.join("level.dat"), b"from-a").unwrap();
    backup::create(&dir, &first, &name).unwrap();
    let mut second = Config::default();
    second.backups.path = "archive-b".into();
    std::fs::write(world.join("level.dat"), b"from-b").unwrap();
    backup::create(&dir, &second, &name).unwrap();
    std::fs::write(world.join("level.dat"), b"current").unwrap();

    let backups = backup::checked_directory(&dir, &first).unwrap().unwrap();
    let shared = Shared::with_install(&dir, None);
    *shared.restore.lock().unwrap() = Some(crate::api::PendingRestore {
        name,
        dimension: None,
        backups,
    });
    // The setting now points at the other folder; the accepted restore still uses archive-a.
    assert!(apply_queued(&shared, &dir, &second).is_none());
    assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), b"from-a");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn chat_cannot_pass_for_the_games_own_stopping_line() {
    let stopping = |line: &str| {
        let m = info_message(line);
        m.starts_with("Stopping server") || m.starts_with("Stopping in ")
    };
    assert!(stopping("[12:00:00] [Server thread/INFO]: Stopping server"));
    assert!(stopping(
        "[12:00:00] [Server thread/INFO]: Stopping in 10 seconds"
    ));
    assert!(!stopping(
        "[12:00:00] [Server thread/INFO]: <Kim> /INFO]: Stopping server"
    ));
    assert!(!stopping(
        "[12:00:00] [Server thread/INFO]: [Kim: Stopping server]"
    ));
    assert!(is_done_message(info_message(
        "[12:00:00] [Server thread/INFO]: Done (2.1s)!"
    )));
    assert!(!is_done_message(info_message(
        "[12:00:00] [Server thread/INFO]: <Kim> Done (2.1s)!"
    )));
}

#[test]
fn a_prune_that_rolled_back_still_lets_the_server_start() {
    let (dir, ow) = prune::tests::world("supervisor-rolled-back");
    // The kept entity record of r.2.0 can't be read: that region fails and rolls back.
    let entity = ow.join("entities/r.2.0.mca");
    let mut broken = std::fs::read(&entity).unwrap();
    broken[8192..8196].copy_from_slice(&u32::MAX.to_be_bytes());
    std::fs::write(&entity, &broken).unwrap();
    let terrain = std::fs::read(ow.join("region/r.2.0.mca")).unwrap();
    std::fs::write(dir.join("server.toml"), config::TEMPLATE).unwrap();
    let mut config = Config::load(&dir).unwrap();
    config.prune_chunks.mode = horizon_server_launch::prune::Mode::Delete;
    config.prune_chunks.spawn_radius = 4;
    let shared = Shared::with_install(&dir, None);
    prepare_world(&shared, &dir, &config).unwrap();
    assert_eq!(std::fs::read(ow.join("region/r.2.0.mca")).unwrap(), terrain);
    assert_eq!(std::fs::read(&entity).unwrap(), broken);
    assert!(!ow.join(".horizon-prune").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_dry_run_runs_synchronously_before_game_start_and_delete_prunes() {
    let (dir, ow) = prune::native_tests::native_world("supervisor-native-prune");
    let store_dir = ow.join(horizon_platform::world::world_storage::NATIVE_STORE);
    let r2_before = std::fs::read(store_dir.join("r.2.0.sr")).unwrap();
    let toml_dry = format!(
        "{}\n[prune_chunks]\nmode = \"dry-run\"\nspawn_radius = 4\n",
        config::TEMPLATE
    );
    std::fs::write(dir.join("server.toml"), toml_dry).unwrap();
    let config = Config::load(&dir).unwrap();
    let shared = Shared::with_install(&dir, None);
    prepare_world(&shared, &dir, &config).unwrap();
    // Mode was reset to off, report already exists synchronously before return, store untouched.
    assert_eq!(
        Config::load(&dir).unwrap().prune_chunks.mode,
        horizon_server_launch::prune::Mode::Off
    );
    assert_eq!(
        std::fs::read(store_dir.join("r.2.0.sr")).unwrap(),
        r2_before
    );
    let reports: Vec<_> = std::fs::read_dir(dir.join("logs"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    assert_eq!(reports.len(), 1, "dry-run report written synchronously");
    assert!(
        std::fs::read_to_string(&reports[0])
            .unwrap()
            .contains("Would delete (dry run) 3 of 17 chunks")
    );

    // Delete mode prunes and compacts before returning.
    let toml_del = format!(
        "{}\n[prune_chunks]\nmode = \"delete\"\nspawn_radius = 4\n",
        config::TEMPLATE
    );
    std::fs::write(dir.join("server.toml"), toml_del).unwrap();
    let config = Config::load(&dir).unwrap();
    prepare_world(&shared, &dir, &config).unwrap();
    assert_eq!(
        Config::load(&dir).unwrap().prune_chunks.mode,
        horizon_server_launch::prune::Mode::Off
    );
    assert!(std::fs::metadata(store_dir.join("r.2.0.sr")).unwrap().len() < r2_before.len() as u64);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_unrecoverable_prune_blocks_start_even_with_mode_off() {
    let dir =
        std::env::temp_dir().join(format!("horizon-server-prune-gate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("server.toml"), config::TEMPLATE).unwrap();
    let config = Config::load(&dir).unwrap();
    assert_eq!(
        config.prune_chunks.mode,
        horizon_server_launch::prune::Mode::Off
    );
    let dimension = dir.join(&config.world.name);
    std::fs::create_dir_all(dimension.join("region")).unwrap();
    let pending = dimension.join(".horizon-prune");
    std::fs::create_dir_all(&pending).unwrap();
    std::fs::write(
        pending.join("journal.json"),
        br#"{"name":"r.2.0.mca","kinds":["region"]}"#,
    )
    .unwrap();
    let shared = Shared::with_install(&dir, None);
    let error = prepare_world(&shared, &dir, &config).unwrap_err();
    assert!(error.contains("world was not opened"), "{error}");
    assert!(pending.join("journal.json").is_file());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Exit classification: a shutdown asked for since a restart request wins
/// over both restart paths; the exit-code restart needs no shutdown pending.
#[test]
fn exit_classification_lets_a_later_shutdown_win_over_a_restart() {
    let restart_code = Some(crate::engine::RESTART_EXIT_CODE);
    // (code, not_up, restart, shutdown, stopping) -> kind
    let cases = [
        ((Some(1), true, false, false, true), ExitKind::NotUp),
        ((Some(1), false, true, false, true), ExitKind::Restart),
        // The typed-stop-during-restart case: shutdown set, restart asked.
        ((Some(0), false, true, true, true), ExitKind::Stopped),
        (
            (restart_code, false, false, false, true),
            ExitKind::RestartByCode,
        ),
        ((restart_code, false, false, true, true), ExitKind::Stopped),
        ((restart_code, false, true, true, true), ExitKind::Stopped),
        ((Some(0), false, false, false, false), ExitKind::Stopped),
        ((Some(1), false, false, false, false), ExitKind::Crashed),
        ((None, false, false, false, false), ExitKind::Crashed),
    ];
    for ((code, not_up, restart, shutdown, stopping), want) in cases {
        assert_eq!(
            classify_exit(code, not_up, restart, shutdown, stopping),
            want,
            "code={code:?} not_up={not_up} restart={restart} shutdown={shutdown} stopping={stopping}"
        );
    }
}

#[test]
fn conversion_journal_blocks_prepare_world_before_rewriting_server_toml() {
    for with_native_marker in [false, true] {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-convert-gate-{with_native_marker}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // server.toml asks for a prune: a prepare_world that ran it would rewrite the mode to off.
        let toml_text = format!("{}\n[prune_chunks]\nmode = \"delete\"\n", config::TEMPLATE);
        std::fs::write(dir.join("server.toml"), &toml_text).unwrap();
        let config = Config::load(&dir).unwrap();
        assert_eq!(
            config.prune_chunks.mode,
            horizon_server_launch::prune::Mode::Delete
        );
        let world = dir.join(&config.world.name);
        std::fs::create_dir_all(&world).unwrap();
        if with_native_marker {
            std::fs::write(
                world.join(horizon_platform::world::world_storage::NATIVE_LEVEL),
                b"native",
            )
            .unwrap();
        }
        std::fs::write(
            world.join(horizon_platform::world::world_storage::CONVERT_JOURNAL),
            b"native\n",
        )
        .unwrap();
        let shared = Shared::with_install(&dir, None);
        let error = prepare_world(&shared, &dir, &config).unwrap_err();
        assert!(error.contains("re-run the conversion"), "{error}");
        assert!(error.contains("world was not opened"), "{error}");
        assert_eq!(
            std::fs::read_to_string(dir.join("server.toml")).unwrap(),
            toml_text,
            "prepare_world must refuse before rewriting server.toml"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn backoff_doubles_up_to_five_minutes() {
    let waits: Vec<u64> = (1..=8).map(|n| backoff(n).as_secs()).collect();
    assert_eq!(waits, [5, 10, 20, 40, 80, 160, 300, 300]);
}

/// An install with releases whose game exits with `code` on `--help`, and a server folder with a world.
#[cfg(unix)]
fn installed(name: &str, releases: &[(&str, i32)]) -> (Arc<Shared>, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let root =
        std::env::temp_dir().join(format!("horizon-server-sw-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let root = {
        std::fs::create_dir_all(&root).unwrap();
        std::fs::canonicalize(&root).unwrap()
    };
    for (tag, code) in releases {
        let release = root.join("releases").join(tag);
        std::fs::create_dir_all(&release).unwrap();
        std::fs::write(release.join("horizon-server"), "").unwrap();
        let engine = release.join("horizon-engine");
        std::fs::write(&engine, format!("#!/bin/sh\nexit {code}\n")).unwrap();
        std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::os::unix::fs::symlink(
        root.join("releases").join(releases[0].0),
        root.join("current"),
    )
    .unwrap();
    let dir = root.join("server");
    std::fs::create_dir_all(dir.join("world")).unwrap();
    std::fs::write(dir.join("world/level.dat"), "before").unwrap();
    let install = launch::Install { root };
    (Shared::with_install(&dir, Some(install)), dir)
}

#[cfg(unix)]
#[test]
#[ignore = "daily"]
fn a_switch_backs_up_then_rolls_back_world_and_release() {
    let (shared, dir) = installed("rollback", &[("v1", 0), ("v2", 0)]);
    let install = shared.install.clone().unwrap();
    // A backup drive outside the server folder when one is available here (`/dev/shm` is a
    // separate filesystem on Linux, so the world move exercises the cross-device fallback).
    let archive = if cfg!(target_os = "linux") && std::path::Path::new("/dev/shm").is_dir() {
        let path = std::path::PathBuf::from(format!(
            "/dev/shm/horizon-server-sw-rollback-archive-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        path
    } else {
        dir.join("archive")
    };
    let mut config = Config::default();
    config.backups.path = archive.to_string_lossy().into_owned();
    let watch = switch(&shared, &dir, &config, "v2", Duration::from_secs(60)).unwrap();
    assert_eq!((watch.from.as_str(), watch.to.as_str()), ("v1", "v2"));
    assert!(watch.backup.ends_with("-before-v2.zip"), "{}", watch.backup);
    assert!(archive.join(&watch.backup).is_file());
    assert_eq!(install.current().as_deref(), Some("v2"));
    assert_eq!(
        shared.update.lock().unwrap().busy.as_deref(),
        Some("Starting the game on v2")
    );
    // The new game wrote to the world, then never came up.
    std::fs::write(dir.join("world/level.dat"), "after").unwrap();
    roll_back(
        &shared,
        &dir,
        &config,
        &watch,
        "the game stopped (exit status: 1)",
    );
    assert_eq!(install.current().as_deref(), Some("v1"));
    // `rollback` won't go to the release that failed.
    assert_eq!(install.previous(), None);
    assert_eq!(
        std::fs::read_to_string(dir.join("world/level.dat")).unwrap(),
        "before"
    );
    let update = shared.update.lock().unwrap();
    assert!(!update.ok && update.busy.is_none() && update.finished == 1);
    let last = update.last.as_deref().unwrap();
    assert!(
        last.starts_with("Rolled back to v1: v2 didn't come up (the game stopped (exit status: 1)); the world is back"),
        "{last}"
    );
    // The world the new game left is kept.
    let kept = last.rsplit_once("is in ").unwrap().1.trim_end_matches(')');
    assert_eq!(
        std::fs::read_to_string(Path::new(kept).join("level.dat")).unwrap(),
        "after"
    );
    let _ = std::fs::remove_dir_all(&archive);
    std::fs::remove_dir_all(&install.root).unwrap();
}

#[cfg(unix)]
#[test]
#[ignore = "daily"]
fn a_game_that_comes_up_ends_the_update_and_prunes_old_releases() {
    let (shared, dir) = installed("prune", &[("v1", 0), ("v2", 0), ("v3", 0)]);
    let install = shared.install.clone().unwrap();
    let mut config = Config::default();
    config.updates.keep = 0;
    let watch = switch(&shared, &dir, &config, "v3", Duration::from_secs(60)).unwrap();
    came_up(&shared, &watch);
    assert_eq!(install.current().as_deref(), Some("v3"));
    // The release before stays for `rollback`; the other one goes.
    assert_eq!(install.previous().as_deref(), Some("v1"));
    assert!(!install.release("v2").exists());
    let update = shared.update.lock().unwrap();
    assert!(update.ok && update.busy.is_none() && update.finished == 1);
    assert_eq!(
        update.last.as_deref(),
        Some("Now on v3 (was v1): the game is up. Deleted old releases: v2")
    );
    drop(update);
    std::fs::remove_dir_all(&install.root).unwrap();
}

#[cfg(unix)]
#[test]
#[ignore = "daily"]
fn a_game_that_cant_load_is_never_switched_to() {
    let (shared, dir) = installed("unloadable", &[("v1", 0), ("v2", 127)]);
    let install = shared.install.clone().unwrap();
    assert!(
        switch(
            &shared,
            &dir,
            &Config::default(),
            "v2",
            Duration::from_secs(60)
        )
        .is_none()
    );
    assert_eq!(install.current().as_deref(), Some("v1"));
    let update = shared.update.lock().unwrap();
    assert!(!update.ok);
    assert!(
        update
            .last
            .as_deref()
            .unwrap()
            .starts_with("Stayed on v1: the game (")
    );
    std::fs::remove_dir_all(&install.root).unwrap();
}

#[test]
fn up_means_this_process_passed_its_readiness_check() {
    let shared = Shared::with_install(Path::new("."), None);
    let set = |phase, pid: Option<u32>, sample: serde_json::Value| {
        let mut state = shared.state.lock().unwrap();
        (state.phase, state.engine_pid, state.sample) = (phase, pid, sample);
    };
    set(
        Phase::Starting,
        Some(7),
        json!({ "pid": 7, "game": { "tps": 20.0 } }),
    );
    assert!(!up(&shared));
    set(Phase::Running, Some(7), json!({ "pid": 7, "game": null }));
    // No AI has no status endpoint; Running is set only after Done for this process.
    assert!(up(&shared));
    // A running phase without a current process cannot satisfy an update check.
    set(
        Phase::Starting,
        Some(8),
        json!({ "pid": 7, "game": { "tps": 20.0 } }),
    );
    assert!(!up(&shared));
    set(
        Phase::Running,
        None,
        json!({ "pid": 8, "game": { "tps": 20.0 } }),
    );
    assert!(!up(&shared));
}

#[test]
fn pump_waits_for_a_non_error_status_after_done() {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::mpsc,
    };

    let dir = std::env::temp_dir().join(format!("horizon-server-readiness-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".horizon")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::fs::write(
        launch::control_path(&dir),
        json!({ "port": port, "token": "t" }).to_string(),
    )
    .unwrap();

    let (error_tx, error_rx) = mpsc::channel();
    let (continue_tx, continue_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let mut first = listener.accept().unwrap().0;
        let mut reader = BufReader::new(first.try_clone().unwrap());
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        first.write_all(b"{\"ok\":true}\n").unwrap();
        request.clear();
        reader.read_line(&mut request).unwrap();
        assert_eq!(request.trim(), "server-status");
        first
            .write_all(b"{\"error\":\"the dedicated server is still starting\"}\n")
            .unwrap();
        error_tx.send(()).unwrap();
        continue_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        drop(reader);
        drop(first);

        let mut second = listener.accept().unwrap().0;
        let mut reader = BufReader::new(second.try_clone().unwrap());
        request.clear();
        reader.read_line(&mut request).unwrap();
        second.write_all(b"{\"ok\":true}\n").unwrap();
        request.clear();
        reader.read_line(&mut request).unwrap();
        assert_eq!(request.trim(), "server-status");
        second.write_all(b"{\"tps\":20.0}\n").unwrap();
    });

    let shared = Shared::with_install(&dir, None);
    let pid = std::process::id();
    shared.state.lock().unwrap().engine_pid = Some(pid);
    pump(
        &shared,
        pid,
        std::io::Cursor::new(b"[12:00:00] [Server thread/INFO]: Done (2.1s)!\n".to_vec()),
        false,
        Default::default(),
    );
    error_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(shared.phase(), Phase::Starting);
    continue_tx.send(()).unwrap();

    let state = shared.state.lock().unwrap();
    let (state, timeout) = shared
        .event_added
        .wait_timeout_while(state, Duration::from_secs(3), |state| {
            state.phase != Phase::Running
        })
        .unwrap();
    assert!(
        !timeout.timed_out(),
        "the successful status reply marks ready"
    );
    assert_eq!(state.phase, Phase::Running);
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pump_does_not_mark_ready_after_a_seen_endpoint_disappears() {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::mpsc,
    };

    let dir = std::env::temp_dir().join(format!(
        "horizon-server-lost-readiness-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".horizon")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let control_path = launch::control_path(&dir);
    std::fs::write(
        &control_path,
        json!({ "port": port, "token": "t" }).to_string(),
    )
    .unwrap();

    let (error_tx, error_rx) = mpsc::channel();
    let (close_tx, close_rx) = mpsc::channel();
    let (closed_tx, closed_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        stream.write_all(b"{\"ok\":true}\n").unwrap();
        request.clear();
        reader.read_line(&mut request).unwrap();
        assert_eq!(request.trim(), "server-status");
        stream
            .write_all(b"{\"error\":\"the dedicated server is still starting\"}\n")
            .unwrap();
        error_tx.send(()).unwrap();
        close_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        drop(reader);
        drop(stream);
        drop(listener);
        closed_tx.send(()).unwrap();
    });

    let shared = Shared::with_install(&dir, None);
    let pid = std::process::id();
    shared.state.lock().unwrap().engine_pid = Some(pid);
    pump(
        &shared,
        pid,
        std::io::Cursor::new(b"[12:00:00] [Server thread/INFO]: Done (2.1s)!\n".to_vec()),
        false,
        Default::default(),
    );
    error_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(shared.phase(), Phase::Starting);

    close_tx.send(()).unwrap();
    closed_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    std::fs::remove_file(control_path).unwrap();

    let state = shared.state.lock().unwrap();
    let (state, timeout) = shared
        .event_added
        .wait_timeout_while(state, Duration::from_millis(800), |state| {
            state.phase == Phase::Starting
        })
        .unwrap();
    assert!(
        timeout.timed_out(),
        "lost endpoint must not mark the game ready"
    );
    assert_eq!(state.phase, Phase::Starting);
    drop(state);

    shared.state.lock().unwrap().phase = Phase::Stopping;
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pump_accepts_done_when_no_control_endpoint_exists() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-no-control-readiness-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".horizon")).unwrap();
    let shared = Shared::with_install(&dir, None);
    let pid = std::process::id();
    shared.state.lock().unwrap().engine_pid = Some(pid);
    pump(
        &shared,
        pid,
        std::io::Cursor::new(b"[12:00:00] [Server thread/INFO]: Done (2.1s)!\n".to_vec()),
        false,
        Default::default(),
    );
    let state = shared.state.lock().unwrap();
    let (state, timeout) = shared
        .event_added
        .wait_timeout_while(state, Duration::from_secs(3), |state| {
            state.phase != Phase::Running
        })
        .unwrap();
    assert!(
        !timeout.timed_out(),
        "Done without a control endpoint is ready"
    );
    assert_eq!(state.phase, Phase::Running);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_console_keeps_reading_after_a_line_that_is_not_utf8() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-console-non-utf8-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let console = console_lines(
        std::io::Cursor::new(b"say caf\xe9\nstop\n".to_vec()),
        Shared::with_install(&dir, None),
        Default::default(),
    );
    let lines: Vec<String> = console.iter().collect();
    assert_eq!(lines, ["say caf\u{fffd}", "stop"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pump_keeps_reading_after_a_line_that_is_not_utf8() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-pump-non-utf8-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let shared = Shared::with_install(&dir, None);
    pump(
        &shared,
        std::process::id(),
        std::io::Cursor::new(b"a\n\xff\xfe\nb\r\nc".to_vec()),
        true,
        Default::default(),
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    let lines = loop {
        let (_, lines) = shared.log.lock().unwrap().since(0);
        if lines.len() >= 4 || Instant::now() > deadline {
            break lines;
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(lines, ["a", "\u{FFFD}\u{FFFD}", "b", "c"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A control-endpoint stub for `dir`: the first `server-status` is answered with the startup
/// stub's error (the game is between `Done` and its first tick), then the gate channel captures
/// the stub until the test lets it go, after which each further connection gets the next of
/// `later_replies` to its `server-status`. Returns the channel told once the error went out,
/// the gate to send on, and the stub thread.
fn startup_stub(
    dir: &Path,
    later_replies: &'static [&'static str],
) -> (mpsc::Receiver<()>, mpsc::Sender<()>, thread::JoinHandle<()>) {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    std::fs::create_dir_all(dir.join(".horizon")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::fs::write(
        launch::control_path(dir),
        json!({ "port": port, "token": "t" }).to_string(),
    )
    .unwrap();
    let (error_tx, error_rx) = mpsc::channel();
    let (gate_tx, gate_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let mut first = listener.accept().unwrap().0;
        {
            let mut reader = BufReader::new(first.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            first.write_all(b"{\"ok\":true}\n").unwrap();
            request.clear();
            reader.read_line(&mut request).unwrap();
            assert_eq!(request.trim(), "server-status");
            first
                .write_all(b"{\"error\":\"the dedicated server is still starting\"}\n")
                .unwrap();
            error_tx.send(()).unwrap();
            gate_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        drop(first);
        for reply in later_replies {
            let mut stream = listener.accept().unwrap().0;
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            stream.write_all(b"{\"ok\":true}\n").unwrap();
            request.clear();
            reader.read_line(&mut request).unwrap();
            assert_eq!(request.trim(), "server-status");
            stream.write_all(format!("{reply}\n").as_bytes()).unwrap();
            drop(reader);
            drop(stream);
        }
    });
    (error_rx, gate_tx, server)
}

/// A management dispatch sent after `Done` but while the control endpoint still answers with
/// the startup stub's error: it waits (as vanilla's `submit(...).join()` does), the phase stays
/// `Starting` and no `server/started` goes out, then the first real answer flips the phase,
/// sends `server/started` and lets the dispatch answer from the game.
#[test]
fn dispatch_after_done_waits_for_readiness_then_answers() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-dispatch-wait-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let shared = Shared::with_install(&dir, None);
    let (_client, note_rx) = crate::management::test_outbox(&shared);
    let pid = std::process::id();
    shared.state.lock().unwrap().engine_pid = Some(pid);
    // The probe's retry, then the dispatch's `players` (`server-status`).
    let (error_rx, gate_tx, server) = startup_stub(&dir, &["{\"tps\":20.0}", "{\"players\":[]}"]);
    pump(
        &shared,
        pid,
        std::io::Cursor::new(b"[12:00:00] [Server thread/INFO]: Done (2.1s)!\n".to_vec()),
        false,
        Default::default(),
    );
    error_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(shared.phase(), Phase::Starting);
    assert!(shared.state.lock().unwrap().done_seen);
    assert!(
        note_rx.recv_timeout(Duration::from_millis(300)).is_err(),
        "`server/started` waits for readiness, not just `Done`"
    );

    let (reply_tx, reply_rx) = mpsc::channel();
    let dispatch_shared = shared.clone();
    let dispatch = thread::spawn(move || {
        let reply = crate::management::receive(
            &dispatch_shared,
            1,
            r#"{"jsonrpc":"2.0","id":1,"method":"minecraft:players"}"#,
        );
        let _ = reply_tx.send(reply);
    });
    assert!(
        reply_rx.recv_timeout(Duration::from_millis(300)).is_err(),
        "the dispatch waits instead of failing from the startup stub"
    );

    gate_tx.send(()).unwrap();
    assert_eq!(
        note_rx
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .as_str(),
        r#"{"jsonrpc":"2.0","method":"minecraft:notification/server/started"}"#
    );
    let reply = reply_rx
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(reply["result"], json!([]));
    assert_eq!(shared.phase(), Phase::Running);
    dispatch.join().unwrap();
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same post-`Done` dispatch, but the run ends before the endpoint ever answers (the
/// initial save failed): the waiter wakes with the pre-initialization refusal, the phase never
/// reaches `Running` and `server/started` is never sent.
#[test]
fn dispatch_after_done_fails_when_the_run_ends_before_readiness() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-dispatch-crash-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let shared = Shared::with_install(&dir, None);
    let (_client, note_rx) = crate::management::test_outbox(&shared);
    let pid = std::process::id();
    shared.state.lock().unwrap().engine_pid = Some(pid);
    let (error_rx, gate_tx, server) = startup_stub(&dir, &[]);
    pump(
        &shared,
        pid,
        std::io::Cursor::new(b"[12:00:00] [Server thread/INFO]: Done (2.1s)!\n".to_vec()),
        false,
        Default::default(),
    );
    error_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(shared.phase(), Phase::Starting);
    assert!(shared.state.lock().unwrap().done_seen);

    let (reply_tx, reply_rx) = mpsc::channel();
    let dispatch_shared = shared.clone();
    let dispatch = thread::spawn(move || {
        let reply = crate::management::receive(
            &dispatch_shared,
            1,
            r#"{"jsonrpc":"2.0","id":1,"method":"minecraft:players"}"#,
        );
        let _ = reply_tx.send(reply);
    });
    assert!(
        reply_rx.recv_timeout(Duration::from_millis(300)).is_err(),
        "the dispatch is waiting out the startup window"
    );

    // What the supervisor does after a crash, before the restart backoff.
    shared.set_phase(Phase::Restarting);
    let reply = reply_rx
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        reply["error"]["data"],
        "Method cannot be dispatched pre server initialization: minecraft:players"
    );
    assert_ne!(shared.phase(), Phase::Running);
    assert!(
        note_rx.recv_timeout(Duration::from_millis(300)).is_err(),
        "`server/started` is never sent for a run that never came up"
    );
    gate_tx.send(()).unwrap();
    dispatch.join().unwrap();
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A stand-in for the game: a shell script, its stdin and output piped as the engine's are.
#[cfg(unix)]
fn game(script: &str) -> Child {
    use std::process::{Command, Stdio};
    Command::new("sh")
        .args(["-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
fn refusing_a_restart_cancels_the_queued_restore_and_finishes_the_update() {
    let dir = std::env::temp_dir().join(format!("horizon-refused-restart-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(config::FILE), "[server]\nport = 'bad'\n").unwrap();
    let shared = Shared::with_install(&dir, None);
    *shared.restore.lock().unwrap() = Some(crate::api::PendingRestore {
        name: "backup.zip".into(),
        dimension: None,
        backups: dir.join("backups"),
    });
    {
        let mut update = shared.update.lock().unwrap();
        update.busy = Some("Restarting".into());
        update.pending = Some(("v2".into(), Duration::from_secs(30)));
    }
    shared.restart.store(true, Ordering::SeqCst);
    assert!(!take_restart(&shared));
    assert!(shared.restore.lock().unwrap().is_none());
    let update = shared.update.lock().unwrap();
    assert!(update.pending.is_none() && update.busy.is_none());
    assert!(!update.ok);
    assert_eq!(update.finished, 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
#[ignore = "daily"]
fn invalid_config_refuses_console_and_requested_restarts_before_stopping_the_game() {
    let dir = std::env::temp_dir().join(format!("horizon-restart-check-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("server.toml"), "[server]\nport = 'bad'\n").unwrap();
    let shared = Shared::with_install(&dir, None);
    let (sender, console) = mpsc::channel();
    sender.send("/restart".to_owned()).unwrap();
    sender.send("list".to_owned()).unwrap();
    shared.restart.store(true, Ordering::SeqCst);
    // The game should receive the next command immediately and exit normally.
    let mut child = game(r#"read line && [ "$line" = list ]"#);
    let exit = supervise(&shared, &mut child, false, &console, &mut None);
    assert!(matches!(exit, Exit::Stopped));
    assert!(child.wait().unwrap().success());
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
#[ignore = "daily"]
fn panel_force_stop_reaps_an_unresponsive_engine() {
    let shared = Shared::with_install(Path::new("."), None);
    let mut child = game("exec sleep 30");
    let (sender, console) = mpsc::channel();
    sender.send("horizon:force-stop".to_string()).unwrap();
    let start = Instant::now();
    assert!(matches!(
        supervise(&shared, &mut child, false, &console, &mut None),
        Exit::Stopped
    ));
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(child.try_wait().unwrap().is_some());
    assert!(shared.shutdown.load(Ordering::SeqCst));
}

#[cfg(unix)]
#[test]
#[ignore = "daily"]
fn panel_force_stop_reaps_an_unresponsive_engine_with_a_full_stdin_pipe() {
    let shared = Shared::with_install(Path::new("."), None);
    let mut child = game("exec sleep 30");
    let (sender, console) = mpsc::channel();
    // `sleep` never reads stdin. Fill the pipe and the writer's queue before asking for a
    // force-stop: the supervise loop must reach it without waiting on a full pipe.
    for _ in 0..200 {
        sender.send("x".repeat(4096)).unwrap();
    }
    sender.send("horizon:force-stop".to_string()).unwrap();
    let start = Instant::now();
    assert!(matches!(
        supervise(&shared, &mut child, false, &console, &mut None),
        Exit::Stopped
    ));
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(child.try_wait().unwrap().is_some());
}

#[cfg(unix)]
/// What the supervisor does once the game has stopped, on another thread: `false` when it ends, `true`
/// when it starts the game again; nothing comes while it waits.
fn after_stop(shared: &Arc<Shared>) -> mpsc::Receiver<bool> {
    let (console, lines) = mpsc::channel::<String>();
    let (done, ended) = mpsc::channel();
    let shared = shared.clone();
    thread::spawn(move || {
        let _console = console;
        let _ = done.send(wait_stopped(&shared, &lines));
    });
    ended
}

#[cfg(unix)]
#[test]
#[ignore = "daily"]
fn a_management_stop_ends_the_supervisor_and_a_stop_in_game_keeps_it() {
    let dir = std::env::temp_dir().join(format!("horizon-server-stop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (_console, console) = mpsc::channel();
    let stop = |shared: &Shared| {
        let answer =
            crate::management_methods::call(shared, 1, "server/stop", &serde_json::Value::Null);
        assert_eq!(answer.ok(), Some(json!(true)));
    };

    // vanilla's `server/stop`: the game saves and stops, then the process exits.
    let shared = Shared::with_install(&dir, None);
    let mut child = game("read line && [ \"$line\" = stop ]");
    let asked = {
        let shared = shared.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            stop(&shared);
        })
    };
    let exit = supervise(&shared, &mut child, false, &console, &mut None);
    asked.join().unwrap();
    assert!(matches!(exit, Exit::Stopped));
    let ended = after_stop(&shared);
    assert_eq!(ended.recv_timeout(Duration::from_secs(5)), Ok(false));

    // A game that stopped by itself (`stop` in game, through RCON) leaves the supervisor and its API up
    // (#8245) until a stop or a start comes.
    let shared = Shared::with_install(&dir, None);
    let mut child = game("exit 0");
    let exit = supervise(&shared, &mut child, false, &console, &mut None);
    assert!(matches!(exit, Exit::Stopped));
    let ended = after_stop(&shared);
    assert!(ended.recv_timeout(Duration::from_millis(300)).is_err());
    stop(&shared);
    assert_eq!(ended.recv_timeout(Duration::from_secs(5)), Ok(false));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
#[ignore = "daily"]
fn the_restart_exit_code_starts_the_game_again_and_others_do_not() {
    let dir = std::env::temp_dir().join(format!("horizon-server-exit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (_console, console) = mpsc::channel();
    let run = |script: &str| {
        let shared = Shared::with_install(&dir, None);
        let mut child = game(script);
        (
            supervise(&shared, &mut child, false, &console, &mut None),
            shared,
        )
    };
    let (exit, shared) = run(&format!("exit {}", engine::RESTART_EXIT_CODE));
    assert!(matches!(exit, Exit::Restart));
    assert_eq!(shared.state.lock().unwrap().phase, Phase::Restarting);
    assert!(matches!(run("exit 0").0, Exit::Stopped));
    assert!(matches!(run("exit 1").0, Exit::Crashed(_)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn one_supervisor_per_folder() {
    let dir = std::env::temp_dir().join(format!("horizon-server-lock-{}", std::process::id()));
    let first = lock(&dir).unwrap();
    assert!(matches!(lock(&dir), Err(LockError::Held { .. })));
    assert!(lock_if_idle(&dir).unwrap().is_none());
    drop(first);
    let released = retried(|| lock(&dir)).unwrap();
    drop(released);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_unusable_state_directory_is_not_a_running_server() {
    let dir = std::env::temp_dir().join(format!("horizon-lock-error-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join(".horizon");
    std::fs::write(&state, "not a directory").unwrap();
    let Err(LockError::Io { path, source }) = lock(&dir) else {
        panic!("a failed probe must report a filesystem error");
    };
    assert_eq!(path, state);
    let expected = format!("{}: {source}", state.display());
    assert_eq!(lock_if_idle(&dir).unwrap_err(), expected);
    assert_eq!(api::Client::open(&dir).err().unwrap(), expected);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A server folder whose `[launch]` holds `lines`, and its shared state.
fn launching(name: &str, lines: &str) -> (Arc<Shared>, PathBuf, Config) {
    let dir = std::env::temp_dir().join(format!("horizon-launch-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(config::FILE), format!("[launch]\n{lines}\n")).unwrap();
    let config = Config::load(&dir).unwrap();
    (Shared::with_install(&dir, None), dir, config)
}

#[test]
#[ignore = "daily"]
fn the_game_starts_only_after_its_before_command_succeeds() {
    let (_console, lines) = mpsc::channel();
    let go = AtomicBool::new(false);
    let (shared, dir, _) = launching("ok", "before = 'echo hi> made.txt'");
    assert_eq!(run_before(&shared, &dir, &lines, &go), Ok(true));
    assert!(
        dir.join("made.txt").is_file(),
        "it runs in the server folder"
    );
    std::fs::remove_dir_all(dir).unwrap();

    let (shared, dir, _) = launching("fails", "before = 'exit 3'");
    assert!(
        run_before(&shared, &dir, &lines, &go)
            .unwrap_err()
            .contains("launch.before")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
fn a_stop_during_the_after_command_lets_it_finish_and_starts_no_other_game() {
    let line = if cfg!(windows) {
        "ping -n 2 127.0.0.1 >nul & echo %HORIZON_SERVER_EXIT%> how.txt"
    } else {
        "sleep 1; echo $HORIZON_SERVER_EXIT > how.txt"
    };
    let (shared, dir, config) = launching(
        "after",
        &format!("after = '{line}'\nenv = 'HORIZON_SERVER_EXIT=mine'"),
    );
    let (_console, lines) = mpsc::channel();
    // One request, though it sets two flags.
    shared.shut_down();
    let go = AtomicBool::new(false);
    assert!(run_after(
        &shared,
        &dir,
        &config,
        &Exit::Restart,
        &lines,
        &go
    ));
    assert!(shared.shutdown.load(Ordering::SeqCst));
    assert_eq!(
        std::fs::read_to_string(dir.join("how.txt")).unwrap().trim(),
        "restarted"
    );
    std::fs::remove_dir_all(dir).unwrap();
}
