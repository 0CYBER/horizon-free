use super::*;
use std::io::{BufRead, BufReader, Write};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("horizon-servers-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_registry_report(resources: &Path) {
    fs::write(resources.join("registries.json"), "{}").unwrap();
}

/// A world the game has open is not read while it writes it, and the copy
/// leaves the lock file out.
#[test]
fn a_world_open_in_the_game_is_not_copied() {
    let dir = scratch("copy-open");
    let from = dir.join("saves/Open");
    fs::create_dir_all(&from).unwrap();
    fs::write(from.join("level.dat"), b"level").unwrap();
    let to = dir.join("server/world");
    {
        let _game = crate::worlds::lock_world(&from).unwrap();
        let error = copy_world(&from, &to).unwrap_err();
        assert!(error.contains("is open in the game"), "{error}");
        assert!(!to.exists(), "nothing is written while the game holds it");
    }
    copy_world(&from, &to).unwrap();
    assert_eq!(fs::read(to.join("level.dat")).unwrap(), b"level");
    assert!(!to.join("session.lock").exists(), "the lock file stays out");
    fs::remove_dir_all(&dir).unwrap();
}

/// A version's staging folders keep the whole name: `with_extension` turned
/// 26.3 into `26.copying`, so two versions shared one staging folder.
#[test]
fn a_versions_staging_folder_keeps_its_whole_name() {
    let files = Path::new("game-files/horizon-client/26.3");
    assert_eq!(
        staging(files, "copying"),
        PathBuf::from("game-files/horizon-client/26.3.copying")
    );
    assert_eq!(
        staging(files, "old"),
        PathBuf::from("game-files/horizon-client/26.3.old")
    );
    assert_ne!(
        staging(files, "copying"),
        staging(Path::new("game-files/horizon-client/26.4.1"), "copying"),
        "two versions do not stage into one folder"
    );
}

/// A folder just copied is renamed once a scanner lets go of a file in it.
#[cfg(windows)]
#[test]
fn a_folder_with_a_file_held_for_a_moment_is_still_renamed() {
    let dir = scratch("busy-rename");
    let (from, to) = (dir.join("26.3.copying"), dir.join("26.3"));
    fs::create_dir_all(&from).unwrap();
    fs::write(from.join("file"), b"game").unwrap();
    let held = fs::File::open(from.join("file")).unwrap();
    let refused = fs::rename(&from, &to).unwrap_err();
    assert_eq!(refused.raw_os_error(), Some(5), "{refused}");
    let scanner = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(250));
        drop(held);
    });
    runtime_setup::rename_folder(&from, &to).unwrap();
    scanner.join().unwrap();
    assert_eq!(fs::read(to.join("file")).unwrap(), b"game");
    assert!(!from.exists());
    fs::remove_dir_all(&dir).unwrap();
}

/// Only a refusal is tried again, and it is the error once the waits are spent.
#[cfg(windows)]
#[test]
fn a_busy_rename_gives_up_after_its_waits() {
    let run = |code: i32| {
        let mut tries = 0;
        let result = runtime_setup::retry_busy(&[0, 0], || {
            tries += 1;
            Err(std::io::Error::from_raw_os_error(code))
        });
        (result.unwrap_err().raw_os_error(), tries)
    };
    assert_eq!(run(5), (Some(5), 3));
    assert_eq!(run(32), (Some(32), 3));
    assert_eq!(run(2), (Some(2), 1), "a missing folder is not waited for");
}

#[test]
fn free_port_wraps_and_finds_65535() {
    // Deterministic: availability is asked of the predicate, never of real sockets.
    // 65535 itself is searched (the range is inclusive): with 65534 taken the
    // only candidate the predicate offers is 65535.
    assert_eq!(free_port_by(65534, &[65534], &|p| p == 65535), Some(65535));
    // With 65535 taken the search wraps to the unprivileged range, never 0.
    assert_eq!(free_port_by(65535, &[65535], &|p| p == 1024), Some(1024));
    // A taken start moves up one.
    assert_eq!(free_port_by(25565, &[25565], &|p| p == 25566), Some(25566));
    // Exhausted: no candidate is verified free, so no port is reported (never the
    // taken/unbindable `from` presented as free).
    assert_eq!(free_port_by(25565, &[], &|_| false), None);
    assert_eq!(free_port_by(65535, &[65535], &|_| false), None);
}

#[test]
fn folder_names_are_plain() {
    assert_eq!(slug("Ludo's Survival!"), "ludo-s-survival");
    assert_eq!(slug("  "), "server");
    assert_eq!(slug("Été 2026"), "t-2026");
    // Windows device names are not folder names.
    assert_eq!(slug("CON"), "con-1");
    assert_eq!(slug("nul"), "nul-1");
    assert_eq!(slug("LPT9"), "lpt9-1");
    assert_eq!(slug("console"), "console");
    assert_eq!(slug("com10"), "com10");
    assert_eq!(service_suffix(Path::new("/x/My World")), "my-world");
}

/// A server whose folder is unreadable right now stays listed: creating or
/// forgetting another one writes back every entry the file held, not just the
/// ones `list()` shows.
#[test]
fn a_mutation_keeps_servers_whose_folder_is_missing() {
    let dir = scratch("keep-missing");
    let file = dir.join("servers.json");
    let entry = |name: &str, slug: &str| Entry {
        name: name.into(),
        dir: dir.join(slug),
        host: None,
    };
    let present = entry("Present", "servers/present");
    fs::create_dir_all(&present.dir).unwrap();
    save_list_at(
        &file,
        &[present.clone(), entry("Unplugged", "servers/unplugged")],
    )
    .unwrap();
    assert_eq!(list_in(&file).len(), 1, "the unplugged one is not shown");
    add_in(&file, entry("Third", "servers/third")).unwrap();
    let names: Vec<String> = entries_at(&file)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["Present", "Unplugged", "Third"]);
    forget_in(&file, &present.dir).unwrap();
    let names: Vec<String> = entries_at(&file)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["Unplugged", "Third"]);
    fs::remove_dir_all(&dir).unwrap();
}

/// A list that is there but unreadable is not silently rewritten from
/// nothing: another window's half-written file must not erase every server.
#[test]
fn an_unreadable_list_is_not_rewritten() {
    let dir = scratch("unreadable-list");
    let file = dir.join("servers.json");
    fs::write(&file, "{not json").unwrap();
    let entry = Entry {
        name: "New".into(),
        dir: dir.join("servers/new"),
        host: None,
    };
    let error = add_in(&file, entry).unwrap_err();
    assert!(error.contains("servers.json"), "{error}");
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "{not json",
        "the file is left as it is"
    );
    assert!(
        list_in(&file).is_empty(),
        "the page shows none rather than failing"
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_panel_port_never_lands_on_the_game_port() {
    // Everything below the game port is taken or busy, and the game port
    // itself binds: the panel scan must skip it, not select it.
    let (port, panel) = create_ports_with(&[], |p| p >= 25565);
    assert_eq!(port, 25565);
    assert_eq!(panel, 25566);
    // The common case: distinct first choices.
    let (port, panel) = create_ports_with(&[25565, 8130], |_| true);
    assert_eq!((port, panel), (25566, 8131));
}

#[test]
fn create_asks_init_and_config_set() {
    let spec = NewServer {
        name: "Friends".into(),
        world: World::New {
            seed: " 12345 ".into(),
        },
        players: vec!["Alex".into(), "Steve".into()],
        eula: true,
        check_accounts: false,
        ..NewServer::default()
    };
    assert_eq!(
        init_args(&spec, "world", 25566).join(" "),
        "init --yes --eula --world world --seed 12345 --port 25566 --whitelist --offline \
         --player Alex --player Steve --op Alex"
    );
    let open = NewServer {
        friends_only: false,
        world: World::Copy("/saves/Old".into()),
        ..NewServer::default()
    };
    assert_eq!(
        init_args(&open, "old", 25565).join(" "),
        "init --yes --world old --port 25565 --no-whitelist"
    );
    assert_eq!(
        settings_args(&spec, 8131).join(" "),
        "config set world.game_mode=survival world.difficulty=normal server.max_players=10 \
         server.motd=Friends panel.bind=127.0.0.1:8131"
    );
}

#[cfg(unix)]
#[test]
fn programs_are_laid_out_as_install_sh_does() {
    let root = scratch("runtime");
    let version = root.join("versions/v1");
    fs::create_dir_all(
        version
            .join(".local/horizon-client")
            .join(crate::browser::GAME),
    )
    .unwrap();
    fs::write(version.join(PROGRAM), "server").unwrap();
    fs::write(version.join("horizon-client"), "game").unwrap();
    fs::write(version.join(".installed"), "").unwrap();
    crate::game_app::ensure(&version).unwrap();
    fs::write(
        version
            .join(".local/horizon-client")
            .join(crate::browser::GAME)
            .join("horizon-resources.json"),
        "{}",
    )
    .unwrap();
    let rt = root.join("runtime");
    set_up_in(&rt, &version, "v1", crate::browser::GAME).unwrap();
    assert_eq!(
        fs::read_to_string(rt.join("current").join(PROGRAM)).unwrap(),
        "server"
    );
    // The release is an installation the game runs from: it carries the completion marker, empty.
    let marker = rt.join("releases/v1/.installed");
    assert!(marker.is_file());
    assert_eq!(fs::metadata(&marker).unwrap().len(), 0);
    // The game's macOS bundle is the launcher's, not the server's.
    assert!(!rt.join("releases/v1/Horizon.app").exists());
    // The release finds the game files where horizon-server looks: .local beside it.
    assert!(rt
        .join("current/.local/horizon-client")
        .join(crate::browser::GAME)
        .join("horizon-resources.json")
        .is_file());
    // Again with newer game files: only they change, swapped in whole.
    fs::write(
        version
            .join(".local/horizon-client")
            .join(crate::browser::GAME)
            .join("horizon-resources.json"),
        "{\"new\":1}",
    )
    .unwrap();
    set_up_in(&rt, &version, "v1", crate::browser::GAME).unwrap();
    assert_eq!(
        fs::read_to_string(game_files(&rt, crate::browser::GAME).join("horizon-resources.json"))
            .unwrap(),
        "{\"new\":1}"
    );
    assert!(!staging(&game_files(&rt, crate::browser::GAME), "old").exists());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_release_carries_the_completion_marker_the_game_opens() {
    let root = scratch("runtime-marker");
    let version = root.join("versions/v1");
    fs::create_dir_all(
        version
            .join(".local/horizon-client")
            .join(crate::browser::GAME),
    )
    .unwrap();
    fs::write(version.join(PROGRAM), "server").unwrap();
    fs::write(version.join(crate::backend::CLIENT), "game").unwrap();
    fs::write(version.join(".installed"), "").unwrap();
    fs::write(
        version
            .join(".local/horizon-client")
            .join(crate::browser::GAME)
            .join("horizon-resources.json"),
        "{}",
    )
    .unwrap();
    let rt = root.join("runtime");
    set_up_in(&rt, &version, "v1", crate::browser::GAME).unwrap();
    let marker = rt.join("releases/v1/.installed");
    assert!(marker.is_file());
    assert_eq!(fs::metadata(&marker).unwrap().len(), 0);
    // A release an older launcher laid down has no marker: setting up again restores it.
    fs::remove_file(&marker).unwrap();
    set_up_in(&rt, &version, "v1", crate::browser::GAME).unwrap();
    assert!(marker.is_file());
    assert_eq!(fs::metadata(&marker).unwrap().len(), 0);
    // The engine opens an empty regular file: a marker that is not one is replaced, not trusted.
    fs::write(&marker, "installed").unwrap();
    set_up_in(&rt, &version, "v1", crate::browser::GAME).unwrap();
    assert_eq!(fs::metadata(&marker).unwrap().len(), 0);
    fs::remove_dir_all(&root).unwrap();
}

#[cfg(windows)]
#[test]
fn the_engine_finds_every_unit_it_leases_registered() {
    use horizon_platform::mod_package::{
        holder, locks::LockMode, runtime_leases::open_directory, runtime_leases::Registry,
        selection::LaunchArguments,
    };
    // The launcher home and the runtime the launcher publishes there: a child process's own.
    const ACTOR: &str = "HORIZON_SERVER_LEASES_TEST_ACTOR";
    if std::env::var_os(ACTOR).is_none() {
        let launcher_home = tempfile::tempdir().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "servers::tests::the_engine_finds_every_unit_it_leases_registered",
                "--nocapture",
            ])
            .env(ACTOR, "1")
            .env("HORIZON_LAUNCHER_HOME", launcher_home.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}\n{stderr}");
        assert!(
            stdout.contains("test result: ok. 1 passed;"),
            "exact-name child did not run one test:\n{stdout}\n{stderr}"
        );
        return;
    }
    // A prepared version, the runtime `set_up` lays down from it, and a server folder.
    let data = backend::data_dir();
    let version = data.join("versions/v1");
    let prepared = version
        .join(".local/horizon-client")
        .join(crate::browser::GAME);
    fs::create_dir_all(&prepared).unwrap();
    fs::write(version.join(PROGRAM), "server").unwrap();
    fs::write(version.join(crate::backend::CLIENT), "game").unwrap();
    fs::write(version.join(".installed"), "").unwrap();
    fs::write(prepared.join("horizon-resources.json"), "{}").unwrap();
    write_registry_report(&prepared);
    let rt = runtime_root();
    set_up_in(&rt, &version, "v1", crate::browser::GAME).unwrap();
    let server = data.join("servers/survival");
    fs::create_dir_all(&server).unwrap();
    // A release an older launcher laid down has no marker, and run_managed supplies it.
    let marker = rt.join("releases/v1/.installed");
    fs::remove_file(&marker).unwrap();
    // The engine command `run_managed` prepares: the release's game, its prepared game files.
    let mut engine = Command::new(rt.join("current").join(crate::backend::CLIENT));
    engine
        .arg("--resources")
        .arg(game_files(&rt, crate::browser::GAME))
        .current_dir(&server);
    let leases = lease_engine(&engine, &data).unwrap();

    // What the game does at start: lock each unit `lease_paths` names, creating none.
    let data = data.canonicalize().unwrap();
    let selection = LaunchArguments::for_command(&engine).unwrap();
    let units = holder::lease_paths(
        Path::new(engine.get_program()),
        &selection,
        &data,
        engine.get_current_dir().unwrap(),
    )
    .unwrap();
    let install = units
        .iter()
        .find(|(_, complete)| *complete)
        .map(|(unit, _)| unit)
        .expect("the release is an installation");
    assert!(install.ends_with("releases/v1"));
    assert_eq!(fs::metadata(install.join(".installed")).unwrap().len(), 0);
    let registry = Registry::existing(&data).unwrap();
    let missing: Vec<_> = units
        .iter()
        .filter(|(unit, _)| {
            let directory = open_directory(unit).unwrap();
            registry.lock(&directory, LockMode::Shared).is_err()
        })
        .map(|(unit, _)| unit.display().to_string())
        .collect();
    drop(leases);
    assert!(
        missing.is_empty(),
        "units the game cannot lease: {missing:?}"
    );
}

/// When the server list cannot be saved, the just-initialized folder goes
/// away with the failure instead of staying orphaned and unlisted (its ports
/// would not be reserved either, as `ports_taken` reads the list).
#[cfg(unix)]
#[test]
fn a_server_whose_listing_fails_leaves_no_folder_behind() {
    use std::os::unix::fs::PermissionsExt;
    // A child process's own launcher home, like the lease test's.
    const ACTOR: &str = "HORIZON_SERVER_CREATE_TEST_ACTOR";
    if std::env::var_os(ACTOR).is_none() {
        let launcher_home = tempfile::tempdir().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "servers::tests::a_server_whose_listing_fails_leaves_no_folder_behind",
                "--nocapture",
            ])
            .env(ACTOR, "1")
            .env("HORIZON_LAUNCHER_HOME", launcher_home.path())
            .env("HORIZON_HOME", launcher_home.path().join("home"))
            .env("XDG_DATA_HOME", launcher_home.path().join("xdg-data"))
            .env("XDG_CONFIG_HOME", launcher_home.path().join("xdg-config"))
            .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
            .env("HORIZON_NO_AUDIO", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}\n{stderr}");
        assert!(
            stdout.contains("test result: ok. 1 passed;"),
            "exact-name child did not run one test:\n{stdout}\n{stderr}"
        );
        return;
    }
    // A prepared version laid out as the lease test's, with a stub server
    // program that accepts every command.
    let data = backend::data_dir();
    let version = data.join("versions/v1");
    let prepared = version
        .join(".local/horizon-client")
        .join(horizon_platform::version::VERSION_ID);
    fs::create_dir_all(&prepared).unwrap();
    fs::write(version.join(PROGRAM), "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(version.join(PROGRAM), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(version.join(crate::backend::CLIENT), "game").unwrap();
    fs::write(version.join(".installed"), "").unwrap();
    fs::write(prepared.join("horizon-resources.json"), "{}").unwrap();
    write_registry_report(&prepared);
    set_up_in(
        &runtime_root(),
        &version,
        "v1",
        horizon_platform::version::VERSION_ID,
    )
    .unwrap();
    assert!(program().is_some() && game_files_ready());
    // A directory at `servers.json` fails `add()` (while `ports_taken()` tolerates an unreadable
    // list), so `create()` still creates the folder, runs `init` and `settings`, then fails when
    // updating the listing and removes the new folder.
    fs::create_dir_all(data.join("servers.json")).unwrap();
    let spec = NewServer {
        name: "Friends".into(),
        eula: true,
        ..NewServer::default()
    };
    let error = create(&spec, Some("v1"), &|_| {}).unwrap_err();
    assert!(
        !data.join("servers/friends").exists(),
        "no orphan folder behind the failed listing: {error:?}"
    );
}

#[cfg(windows)]
#[test]
fn an_engine_from_outside_the_launcher_is_left_alone() {
    let root = scratch("engine-outside");
    let data = root.join("data");
    fs::create_dir_all(&data).unwrap();
    let version = root.join("version");
    fs::create_dir_all(&version).unwrap();
    fs::write(version.join(crate::backend::CLIENT), "game").unwrap();
    let mut engine = Command::new(version.join(crate::backend::CLIENT));
    engine.arg("--resources").arg(version.join("resources"));
    // `[engine] engine.path` and the PATH can name an engine of the player's: the game takes no
    // leases there, and the launcher writes neither a marker nor a claim into that folder.
    assert!(lease_engine(&engine, &data).unwrap().is_empty());
    assert!(!version.join(".installed").exists());
    // Another installation inside the launcher's data (a version its cleanup invalidated) is not the
    // launcher's runtime either: completing it would list a deleted version as installed again.
    let version = data.join("versions/v9");
    fs::create_dir_all(&version).unwrap();
    fs::write(version.join(crate::backend::CLIENT), "game").unwrap();
    let mut engine = Command::new(version.join(crate::backend::CLIENT));
    engine.arg("--resources").arg(version.join("resources"));
    assert!(lease_engine(&engine, &data).unwrap().is_empty());
    assert!(!version.join(".installed").exists());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn problems_say_what_to_do() {
    let dir = scratch("problems");
    let port = Problem::explain_with(
        "",
        "[Server thread/WARN]: **** FAILED TO BIND TO PORT!\nThe exception was: Address already in use (os error 48)",
        &dir,
    );
    assert!(port.message.contains("already used"), "{}", port.message);
    assert!(matches!(port.fix, Some(Fix::UsePort(p)) if p > 25565));
    let files = Problem::explain_with(
        "horizon-server: no prepared game files. Horizon reads them from",
        "",
        &dir,
    );
    assert_eq!(files.fix, Some(Fix::Prepare(None)));
    let reports = Problem::explain_with(
        "",
        "**** FAILED TO BIND TO PORT!\nThe exception was: registries.json not found next to the resources",
        &dir,
    );
    assert_eq!(reports.fix, Some(Fix::Prepare(None)));
    let other = Problem::explain_with("horizon-server: a server is already running in x", "", &dir);
    assert_eq!(other, Problem::plain("A server is already running in x"));
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn lists_and_status_read_as_vanilla_and_the_supervisor_write_them() {
    let dir = scratch("lists");
    fs::write(
        dir.join("whitelist.json"),
        r#"[{"uuid": "a", "name": "Alex"}, {"uuid": "b", "name": "Steve"}]"#,
    )
    .unwrap();
    assert_eq!(names(&dir, "whitelist.json"), ["Alex", "Steve"]);
    assert!(names(&dir, "ops.json").is_empty());
    fs::remove_dir_all(&dir).unwrap();

    let s = Status::parse(&json!({
        "phase": "running", "engine_uptime_seconds": 61, "crashes": 1, "last_crash": "signal: 9",
        "sample": { "rss_bytes": 800_000_000u64, "cpu_percent": 3.5, "game": {
            "tps": 20.0, "mspt": { "average": 4.2 }, "max_players": 10, "paused": false,
            "players": [{ "name": "Alex", "uuid": "u1", "ping": 12 }] } },
        "update": { "installed": "v1", "available": "v2", "busy": null, "last": "Not updated: x", "ok": false }
    }));
    assert_eq!(s.phase, "running");
    assert_eq!(s.players[0].name, "Alex");
    assert_eq!(s.players[0].ping, Some(12));
    assert_eq!(
        (s.tps, s.mspt, s.max_players),
        (Some(20.0), Some(4.2), Some(10))
    );
    assert_eq!(s.update_available.as_deref(), Some("v2"));
    assert_eq!(s.update_last, Some(("Not updated: x".into(), false)));
    assert!(!Status::stopped().running());
}

/// The control API: the token goes with every call, and errors come back as the server words them.
#[test]
fn the_api_sends_the_token() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let server = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for reply in [
            r#"{"phase":"running","sample":{"game":{"players":[]}}}"#,
            r#"{"error":"the game didn't answer"}"#,
        ] {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                head.push_str(&line);
            }
            // Read the body too: closing with it unread would reset the connection.
            let length = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|n| n.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            let mut body = vec![0; length];
            std::io::Read::read_exact(&mut reader, &mut body).unwrap();
            seen.push(head);
            let code = if reply.contains("error") {
                "409 Conflict"
            } else {
                "200 OK"
            };
            let mut stream = stream;
            write!(
                stream,
                "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
        seen
    });
    let dir = scratch("api");
    fs::create_dir_all(dir.join(".horizon")).unwrap();
    fs::write(
        dir.join(".horizon/api.json"),
        json!({ "address": address, "token": "t0k", "pid": 1 }).to_string(),
    )
    .unwrap();
    assert_eq!(status(&dir).phase, "running");
    let api = Api::open(&dir).unwrap();
    assert_eq!(
        api.command("list").unwrap_err(),
        "the game didn't answer".to_string()
    );
    let seen = server.join().unwrap();
    assert!(
        seen[0].starts_with("GET /api/v1/status HTTP/1.1"),
        "{}",
        seen[0]
    );
    assert!(seen
        .iter()
        .all(|h| h.to_ascii_lowercase().contains("authorization: bearer t0k")));
    assert!(seen[1].starts_with("POST /api/v1/command"));
    fs::remove_dir_all(&dir).unwrap();
    // Nothing answers: stopped.
    assert_eq!(status(Path::new("/nonexistent")).phase, "stopped");
}

#[test]
fn deleting_a_stopped_server_moves_its_world_and_backups_to_trash() {
    let root = scratch("delete-stopped");
    let dir = root.join("server");
    let trash = root.join("trash");
    fs::create_dir_all(dir.join("world/region")).unwrap();
    fs::create_dir_all(dir.join("backups")).unwrap();
    fs::write(dir.join("server.toml"), "[server]\n").unwrap();
    fs::write(dir.join("world/region/region.mca"), b"world").unwrap();
    fs::write(dir.join("backups/backup.zip"), b"backup").unwrap();
    trash_stopped_server(&dir, |path| crate::desktop_seams::to_folder(path, &trash)).unwrap();
    assert!(!dir.exists());
    assert_eq!(
        fs::read(trash.join("server/world/region/region.mca")).unwrap(),
        b"world"
    );
    assert_eq!(
        fs::read(trash.join("server/backups/backup.zip")).unwrap(),
        b"backup"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn deleting_refuses_a_live_supervisor_even_when_its_api_is_unavailable() {
    let root = scratch("delete-running");
    fs::create_dir_all(root.join(".horizon")).unwrap();
    fs::write(root.join("server.toml"), "[server]\n").unwrap();
    let lock = fs::File::create(root.join(".horizon/lock")).unwrap();
    lock.try_lock().unwrap();
    let result = trash_stopped_server(&root, |_| panic!("must not move a running server"));
    assert!(result.unwrap_err().contains("Stop the server"));
    assert!(root.join("server.toml").exists());
    drop(lock);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn deleting_refuses_an_unrecognized_folder_and_keeps_files_on_trash_failure() {
    let root = scratch("delete-invalid");
    assert!(trash_stopped_server(&root, |_| panic!("not a server")).is_err());
    fs::write(root.join("server.toml"), "[server]\n").unwrap();
    assert!(
        trash_stopped_server(&root, |_| Err("trash unavailable".into()))
            .unwrap_err()
            .contains("trash unavailable")
    );
    assert!(root.join("server.toml").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_game_mode_comes_from_server_toml() {
    let dir = scratch("game-mode");
    assert_eq!(game_mode(&dir), None);
    fs::write(
        dir.join("server.toml"),
        "[server]\nport = 25565\n\n[world]\nname = \"world\"\ngame_mode = \"creative\"\n",
    )
    .unwrap();
    assert_eq!(game_mode(&dir).as_deref(), Some("creative"));
    fs::write(dir.join("server.toml"), "[server]\nport = 25565\n").unwrap();
    assert_eq!(game_mode(&dir), None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn only_horizon_server_tasks_are_background_servers() {
    let tasks = [
        "horizon-server-survival",
        "OneDrive Update",
        "horizon-serverless",
        "Horizon-Server-x",
    ];
    assert_eq!(
        horizon_tasks(tasks.map(String::from).to_vec()),
        ["horizon-server-survival"]
    );
}

fn write_native_record(dir: &Path, base: &str) {
    fs::write(
        dir.join("native-mods.json"),
        json!({
            "base": base,
            "horizon": "0123456789abcdef0123456789abcdef01234567",
            "target": "client",
            "mods": [],
            "left_out": []
        })
        .to_string(),
    )
    .unwrap();
}

fn write_research_lock(dir: &Path, mc_version: &str) {
    fs::write(
        dir.join("research-lock.json"),
        json!({
            "minecraft": {
                "version": mc_version
            }
        })
        .to_string(),
    )
    .unwrap();
}

#[test]
fn older_managed_runtime_is_ready_and_can_describe_its_start_command() {
    let root = scratch("older-managed-start");
    let rt = root.join("runtime");
    let release = rt.join("current");
    let server = root.join("server");
    let game_version = "26.3";
    let prepared = release.join(".local/horizon-client").join(game_version);
    // Set up the installed layout without needing OS permissions to create the two directory
    // links. The real setup/link lifecycle is covered by the setup tests below.
    let files = game_files(&rt, game_version);
    for folder in [&prepared, &files, &server] {
        fs::create_dir_all(folder).unwrap();
    }
    fs::write(server.join("server.toml"), "").unwrap();
    fs::write(release.join(PROGRAM), "supervisor").unwrap();
    fs::write(
        release.join(format!("horizon-engine{}", std::env::consts::EXE_SUFFIX)),
        "engine",
    )
    .unwrap();
    for folder in [&prepared, &files] {
        fs::write(
            folder.join("horizon-resources.json"),
            r#"{"fixture":"older"}"#,
        )
        .unwrap();
        write_registry_report(folder);
    }
    write_research_lock(&release, game_version);

    assert!(game_files_ready_in(&rt));
    let (_, engine) = managed_engine_command(&rt, &server).unwrap();
    let resource_path = Path::new(engine.get_args().nth(1).unwrap());
    assert_eq!(
        fs::read_to_string(resource_path.join("horizon-resources.json")).unwrap(),
        r#"{"fixture":"older"}"#
    );
    assert_eq!(
        fs::canonicalize(resource_path).unwrap(),
        fs::canonicalize(prepared).unwrap()
    );
    fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn managed_preflight_refuses_a_runtime_switch_instead_of_wrong_version_prepare() {
    let root = scratch("runtime-switch-during-preflight");
    let rt = root.join("runtime");
    let old = rt.join("releases/old");
    let new = rt.join("releases/new");
    let server = root.join("server");
    fs::create_dir_all(&server).unwrap();
    fs::write(server.join("server.toml"), "").unwrap();
    for (release, version) in [(&old, "26.3"), (&new, "26.4.1")] {
        let files = release.join(".local/horizon-client").join(version);
        fs::create_dir_all(&files).unwrap();
        fs::write(release.join(PROGRAM), "supervisor").unwrap();
        fs::write(release.join("horizon-engine"), "engine").unwrap();
        fs::write(files.join("horizon-resources.json"), version).unwrap();
        write_registry_report(&files);
        write_research_lock(release, version);
    }
    let current = rt.join("current");
    point(&current, &old).unwrap();
    let (release, engine) = managed_engine_command(&rt, &server).unwrap();
    let resources = Path::new(engine.get_args().nth(1).unwrap());
    assert_eq!(
        fs::read_to_string(resources.join("horizon-resources.json")).unwrap(),
        "26.3"
    );

    // The updater switches after the launcher has selected the release but before the
    // supervisor's command description searches current. The old version is not in the
    // newly selected release, so without the guard this is a misleading Prepare problem.
    let problem = with_current_release(&rt, |selected| {
        point(&current, &new).unwrap();
        let stale = describe_managed_engine(selected, &server);
        assert!(matches!(&stale, Err(problem) if problem.fix == Some(Fix::Prepare(None))));
        stale
    })
    .unwrap_err();
    assert_eq!(problem.fix, None);
    assert_eq!(
        problem.message,
        "The server runtime changed while preparing to start. Try again."
    );
    assert_eq!(check_current_release(&rt, &release), Err(problem));

    // A retry starts from the new runtime's lock and its prepared files, never the old one.
    let (selected, engine) = managed_engine_command(&rt, &server).unwrap();
    assert_eq!(selected, fs::canonicalize(&new).unwrap());
    let resources = Path::new(engine.get_args().nth(1).unwrap());
    assert_eq!(
        fs::read_to_string(resources.join("horizon-resources.json")).unwrap(),
        "26.4.1"
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn native_build_hosting_copies_base_resources_and_stays_ready_after_base_removal() {
    let root = scratch("native-base-resources");
    let versions = root.join("versions");
    let base = versions.join("v0.3.3");
    let native = versions.join("native-v0.3.3-abc1234");
    let rt = root.join("runtime");

    fs::create_dir_all(base.join(".local/horizon-client/26.3-pre-1")).unwrap();
    fs::write(base.join(PROGRAM), "base-server").unwrap();
    fs::write(base.join(backend::COMPLETE), "").unwrap();
    write_research_lock(&base, "26.3-pre-1");
    fs::write(
        base.join(".local/horizon-client/26.3-pre-1/horizon-resources.json"),
        r#"{"from":"base"}"#,
    )
    .unwrap();
    write_registry_report(&base.join(".local/horizon-client/26.3-pre-1"));

    fs::create_dir_all(&native).unwrap();
    fs::write(native.join(PROGRAM), "native-server").unwrap();
    fs::write(native.join(backend::COMPLETE), "").unwrap();
    write_research_lock(&native, "26.3-pre-1");
    write_native_record(&native, "v0.3.3");

    set_up_from_versions(&rt, &versions, "native-v0.3.3-abc1234").unwrap();

    assert_eq!(
        fs::read_to_string(rt.join("current").join(PROGRAM)).unwrap(),
        "native-server"
    );
    assert_eq!(
        fs::read_to_string(game_files(&rt, "26.3-pre-1").join("horizon-resources.json")).unwrap(),
        r#"{"from":"base"}"#
    );
    assert!(game_files_ready_in(&rt));

    // Removing the base installation must not break readiness of the active runtime.
    fs::remove_dir_all(&base).unwrap();
    assert!(game_files_ready_in(&rt));

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn native_build_hosting_validates_base_record_and_installation() {
    let root = scratch("native-base-validation");
    let versions = root.join("versions");
    let native = versions.join("native-v0.3.3-abc1234");
    let rt = root.join("runtime");
    fs::create_dir_all(&native).unwrap();
    fs::write(native.join(PROGRAM), "native-server").unwrap();

    // Missing native-mods.json
    let err = set_up_from_versions(&rt, &versions, "native-v0.3.3-abc1234").unwrap_err();
    assert!(err.contains("native-mods.json"), "{err}");

    // Invalid base tags
    for bad_base in ["", ".", "..", "../outside", "a/b", "a\\b", "native-other"] {
        write_native_record(&native, bad_base);
        let err = set_up_from_versions(&rt, &versions, "native-v0.3.3-abc1234").unwrap_err();
        assert!(err.contains("invalid base"), "{bad_base:?}: {err}");
    }

    // Missing base installation prompts reinstall
    write_native_record(&native, "v0.3.3");
    let err = set_up_from_versions(&rt, &versions, "native-v0.3.3-abc1234").unwrap_err();
    assert!(err.contains("reinstall"), "{err}");

    // Base folder without completion marker prompts reinstall
    fs::create_dir_all(versions.join("v0.3.3/.local/horizon-client/26.3")).unwrap();
    fs::write(
        versions.join("v0.3.3/.local/horizon-client/26.3/horizon-resources.json"),
        "{}",
    )
    .unwrap();
    let err = set_up_from_versions(&rt, &versions, "native-v0.3.3-abc1234").unwrap_err();
    assert!(err.contains("reinstall"), "{err}");

    fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn native_build_hosting_rejects_base_symlink_outside_versions() {
    let root = scratch("native-base-symlink");
    let versions = root.join("versions");
    let outside = root.join("outside");
    let native = versions.join("native-v0.3.3-abc1234");
    let rt = root.join("runtime");

    fs::create_dir_all(outside.join(".local/horizon-client/26.3")).unwrap();
    fs::write(outside.join(backend::COMPLETE), "").unwrap();
    fs::write(
        outside.join(".local/horizon-client/26.3/horizon-resources.json"),
        "{}",
    )
    .unwrap();

    fs::create_dir_all(&native).unwrap();
    fs::write(native.join(PROGRAM), "native-server").unwrap();
    write_native_record(&native, "v0.3.3");
    std::os::unix::fs::symlink(&outside, versions.join("v0.3.3")).unwrap();

    let err = set_up_from_versions(&rt, &versions, "native-v0.3.3-abc1234").unwrap_err();
    assert!(err.contains("outside versions/"), "{err}");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn hosting_rejects_invalid_research_lock_version() {
    let root = scratch("invalid-research-lock");
    let versions = root.join("versions");
    let version = versions.join("v0.3.3");
    let rt = root.join("runtime");

    fs::create_dir_all(version.join(".local/horizon-client/26.3")).unwrap();
    fs::write(version.join(PROGRAM), "server").unwrap();
    fs::write(
        version.join(".local/horizon-client/26.3/horizon-resources.json"),
        "{}",
    )
    .unwrap();
    write_registry_report(&version.join(".local/horizon-client/26.3"));

    // Traversal version in research-lock.json
    write_research_lock(&version, "../escape");
    let err = set_up_from_versions(&rt, &versions, "v0.3.3").unwrap_err();
    assert!(err.contains("research-lock.json"), "{err}");

    // Malformed research-lock.json
    fs::write(version.join("research-lock.json"), "not json").unwrap();
    let err = set_up_from_versions(&rt, &versions, "v0.3.3").unwrap_err();
    assert!(err.contains("research-lock.json"), "{err}");

    // Valid setup, then corrupt active runtime's research-lock.json -> game_files_ready_in is false
    // and refreshing refuses to report success while the active runtime lock is invalid.
    write_research_lock(&version, "26.3");
    set_up_from_versions(&rt, &versions, "v0.3.3").unwrap();
    assert!(game_files_ready_in(&rt));
    write_research_lock(&rt.join("current"), "../escape");
    assert!(!game_files_ready_in(&rt));
    let err = set_up_from_versions(&rt, &versions, "v0.3.3").unwrap_err();
    assert!(err.contains("research-lock.json"), "{err}");
    assert!(!game_files_ready_in(&rt));

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn hosting_refuses_to_refresh_a_runtime_set_up_for_another_minecraft_version() {
    let root = scratch("runtime-version-mismatch");
    let versions = root.join("versions");
    let rt = root.join("runtime");

    let current = versions.join("v0.3.3");
    fs::create_dir_all(current.join(".local/horizon-client/26.3")).unwrap();
    fs::write(current.join(PROGRAM), "server").unwrap();
    fs::write(
        current.join(".local/horizon-client/26.3/horizon-resources.json"),
        "{}",
    )
    .unwrap();
    write_registry_report(&current.join(".local/horizon-client/26.3"));
    write_research_lock(&current, "26.3");
    set_up_from_versions(&rt, &versions, "v0.3.3").unwrap();
    assert!(game_files_ready_in(&rt));

    let other = versions.join("v0.4.0");
    fs::create_dir_all(other.join(".local/horizon-client/26.3-pre-1")).unwrap();
    fs::write(other.join(PROGRAM), "other-server").unwrap();
    fs::write(
        other.join(".local/horizon-client/26.3-pre-1/horizon-resources.json"),
        "{}",
    )
    .unwrap();
    write_registry_report(&other.join(".local/horizon-client/26.3-pre-1"));
    write_research_lock(&other, "26.3-pre-1");

    let err = set_up_from_versions(&rt, &versions, "v0.4.0").unwrap_err();
    assert!(err.contains("already set up for Minecraft 26.3"), "{err}");
    assert!(!game_files(&rt, "26.3-pre-1")
        .join("horizon-resources.json")
        .is_file());
    assert!(game_files_ready_in(&rt));

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_server_command_refuses_the_game_home() {
    let refused = command(&crate::backend::game_home(), &["status"]).unwrap_err();
    assert!(refused.contains("Horizon"), "{refused}");
}

#[test]
fn a_server_has_started_when_it_did_not_run_before_or_runs_with_a_new_engine() {
    let status = |phase: &str, uptime, crashes| Status {
        phase: phase.into(),
        uptime,
        crashes,
        ..Status::default()
    };
    let now = status("running", Some(20), 1);
    assert!(now.started_since(None));
    // `horizon-server restart` shows "restarting" and never "stopped".
    for phase in ["stopped", "starting", "restarting"] {
        assert!(now.started_since(Some(&status(phase, None, 1))), "{phase}");
    }
    // Running at both looks: a younger engine, or one that crashed and came back.
    assert!(now.started_since(Some(&status("running", Some(500), 1))));
    assert!(now.started_since(Some(&status("running", Some(5), 0))));
    assert!(!now.started_since(Some(&status("running", Some(15), 1))));
    // Not running now: no start.
    assert!(!status("restarting", None, 1).started_since(None));
}

#[test]
fn a_running_servers_port_is_the_one_it_was_started_with() {
    let dir = std::env::temp_dir().join(format!("horizon-started-port-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let port_of = |text: &str| {
        fs::write(dir.join("server.properties"), text).unwrap();
        started_port(&dir)
    };
    let text = "#Minecraft server properties\nquery.port=25565\nserver-ip=\nserver-port=25570\n";
    assert_eq!(port_of(text), Some(25570));
    // Started again on another port: the router must not keep the old one open.
    let up = |uptime| Status {
        uptime,
        ..Status::default()
    };
    let held = Duration::from_secs(60);
    assert!(may_listen_on(&dir, 25570, &up(Some(5)), held));
    assert!(!may_listen_on(&dir, 25565, &up(Some(5)), held));
    // Not started again since: only the file was edited.
    assert!(may_listen_on(&dir, 25565, &up(Some(90)), held));
    // Behind `[proxy]` the game listens on a port of its own, for this computer only.
    assert_eq!(port_of("server-ip=127.0.0.1\nserver-port=40123\n"), None);
    assert_eq!(port_of("server-port=\n"), None);
    fs::remove_dir_all(&dir).unwrap();
    assert_eq!(started_port(&dir), None);
    // Not known: no reason to take the port away.
    assert!(may_listen_on(&dir, 25565, &up(Some(5)), held));
}
