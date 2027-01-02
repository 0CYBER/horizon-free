use super::*;
use std::collections::BTreeMap;

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "horizon-launcher-instances-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// Every file under `dir`, relative, with its bytes.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for e in fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                out.insert(p.strip_prefix(root).unwrap().into(), fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// A game home as a player has it before instances: worlds, options, packs, a session, an
/// imported modpack and a registry modpack with their own worlds.
fn player_home(home: &Path) {
    put(&home.join("saves/World/level.dat"), "world");
    put(&home.join("saves/World/region/r.0.0.mca"), "region");
    put(&home.join("saves/Other/level.dat"), "other");
    put(&home.join("options.txt"), "fov:90\n");
    put(&home.join("horizon-player.txt"), "name:Player123\n");
    put(&home.join("resourcepacks/faithful.zip"), "pack");
    put(&home.join("logs/latest.log"), "log");
    put(&home.join("sessions/a.json"), "token");
    put(&home.join("telemetry/consent.json"), "{}");
    let pack = horizon_port_pack::import::Pack {
        name: "Small Pack".into(),
        ..Default::default()
    };
    put(
        &home.join("ports/small-pack/pack.json"),
        &serde_json::to_string(&pack).unwrap(),
    );
    put(
        &home.join("ports/small-pack/home/saves/Modded/level.dat"),
        "modded",
    );
    put(
        &home.join("horizon-packs/cozy/pack.json"),
        r#"{"id":"cozy","name":"Cozy","version":"1.0.0","sha256":"00","mods":[]}"#,
    );
    put(
        &home.join("horizon-packs/cozy/home/saves/Cozy/level.dat"),
        "cozy",
    );
}

#[test]
fn build_choices_start_balanced_and_are_remembered_per_instance() {
    use crate::native_mods::Profile;
    let root = scratch("native-build-choices");
    let game = root.join("game");
    let data = root.join("launcher");
    for id in ["first", "second"] {
        fs::create_dir_all(game.join("instances").join(id)).unwrap();
    }
    for instance in list_in(&game, &data) {
        assert_eq!(instance.native_profile, Profile::Optimized);
    }
    let choose = |id, profile| {
        edit_in(&game, &data, id, |meta| meta.native_profile = Some(profile)).unwrap()
    };
    choose("first", Profile::Optimized);
    choose("second", Profile::Optimized);
    let before = fs::read(data.join("instances.json")).unwrap();
    for unknown in [serde_json::json!("future"), serde_json::json!(42)] {
        let mut stored: serde_json::Value = serde_json::from_slice(&before).unwrap();
        stored["instances"]["first"]["native_profile"] = unknown;
        stored["instances"]["first"]["version"] = serde_json::json!("kept-version");
        fs::write(
            data.join("instances.json"),
            serde_json::to_vec(&stored).unwrap(),
        )
        .unwrap();
        edit_in(&game, &data, "second", |meta| {
            meta.name = Some("Still here".into())
        })
        .unwrap();
        let loaded = list_in(&game, &data);
        assert_eq!(
            find_in(&loaded, "first").unwrap().native_profile,
            Profile::Optimized
        );
        assert_eq!(
            find_in(&loaded, "first").unwrap().version.as_deref(),
            Some("kept-version")
        );
        let neighbour = find_in(&loaded, "second").unwrap();
        assert_eq!(neighbour.native_profile, Profile::Optimized);
        assert_eq!(neighbour.name, "Still here");
    }
    fs::write(data.join("instances.json"), before).unwrap();
    choose("second", Profile::Optimized);
    let again = list_in(&game, &data);
    assert_eq!(
        find_in(&again, "first").unwrap().native_profile,
        Profile::Optimized
    );
    assert_eq!(
        find_in(&again, "second").unwrap().native_profile,
        Profile::Optimized
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_new_player_name_replaces_the_kept_one_everywhere() {
    let root = scratch("newname");
    let (home, data) = (root.join("horizon"), root.join("launcher"));
    player_home(&home);
    // An own instance that has the old name, and one with no file yet.
    put(
        &home.join("instances/one/horizon-player.txt"),
        "name:Player123\n",
    );
    fs::create_dir_all(home.join("instances/two")).unwrap();
    let name = new_player_name_in(&home, &data).unwrap();
    assert_ne!(name, "Player123");
    assert!(name.starts_with("Player") && name.len() == 11);
    let kept = |home: &Path| fs::read_to_string(home.join("horizon-player.txt")).unwrap();
    for h in [
        &home,
        &home.join("instances/one"),
        &home.join("instances/two"),
        &home.join("ports/small-pack/home"),
        &home.join("horizon-packs/cozy/home"),
    ] {
        assert_eq!(kept(h), format!("name:{name}\n"), "{}", h.display());
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn existing_worlds_stay_where_they_are_and_every_folder_becomes_an_instance() {
    let root = scratch("migrate");
    let (home, data) = (root.join("horizon"), root.join("launcher"));
    player_home(&home);
    let before = files(&home);

    // A launcher with instances, on a player's existing folders: no instances.json yet.
    let all = list_in(&home, &data);
    let ids: Vec<&str> = all.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, [DEFAULT, "pack:cozy", "port:small-pack"]);
    assert_eq!(all[0].name, "Horizon");
    assert_eq!(all[0].home, home);
    assert_eq!(all[1].home, home.join("horizon-packs/cozy/home"));
    assert_eq!(all[2].name, "Small Pack");
    assert_eq!(all[2].home, home.join("ports/small-pack/home"));

    // Everything the player can do with instances, then not one byte of theirs has moved.
    let empty = create_in(&home, &data, "Survival", None, None).unwrap();
    let copy = create_in(&home, &data, "My copy", Some(&all[0]), None).unwrap();
    edit_in(&home, &data, DEFAULT, |m| m.name = Some("Main".into())).unwrap();
    edit_in(&home, &data, "Small Pack", |m| {
        m.icon = Some(Icon::Texture("diamond".into()));
        m.group = Some("Modded".into());
    })
    .unwrap();
    let after = files(&home);
    for (path, bytes) in &before {
        assert_eq!(after.get(path), Some(bytes), "{} changed", path.display());
    }
    assert!(!data.join("settings.json").exists());

    // The empty one has only the player's options and name; the copy has the worlds and
    // packs, never the sessions, logs, data collection or other instances.
    assert_eq!(empty.home, home.join("instances/survival"));
    let empty_files: Vec<PathBuf> = files(&empty.home).into_keys().collect();
    assert_eq!(
        empty_files,
        [PathBuf::from("horizon-player.txt"), "options.txt".into()]
    );
    let copied = files(&copy.home);
    for kept in [
        "saves/World/region/r.0.0.mca",
        "saves/Other/level.dat",
        "resourcepacks/faithful.zip",
    ] {
        assert_eq!(copied[Path::new(kept)], before[Path::new(kept)]);
    }
    assert!(copied.keys().all(|p| {
        let top = p.components().next().unwrap().as_os_str().to_str().unwrap();
        !NOT_COPIED.contains(&top)
    }));

    let all = list_in(&home, &data);
    assert_eq!(all[0].name, "Main");
    let port = find_in(&all, "port:small-pack").unwrap();
    assert_eq!(port.group.as_deref(), Some("Modded"));
    assert_eq!(port.home, home.join("ports/small-pack/home"));
    fs::remove_dir_all(&root).unwrap();
}

/// An imported pack is listed as an instance from its `pack.json` alone: neither its reports nor
/// its carried mods are read, however many files they hold (#18074). The Modpacks page reads them
/// whole, on a thread.
#[test]
fn imported_packs_are_listed_without_reading_their_mods() {
    let root = scratch("listed-ports");
    let (home, data) = (root.join("horizon"), root.join("launcher"));
    player_home(&home);
    let carry = home.join("ports/small-pack/mods/chipped/carry");
    put(
        &carry.join("horizon-mod.toml"),
        "id = \"chipped\"
",
    );
    for i in 0..50 {
        put(
            &carry.join(format!("assets/chipped/models/block/b{i}.json")),
            "{}",
        );
    }
    // Not a pack: no `pack.json`.
    put(&home.join("ports/half-imported/coverage.json"), "[]");
    let loads = || crate::modpacks::tests::LOADS.with(std::cell::Cell::get);

    let before = loads();
    let all = list_in(&home, &data);
    let ports: Vec<_> = all.iter().filter(|i| i.kind == Kind::Port).collect();
    assert_eq!(ports.len(), 1);
    assert_eq!(ports[0].id, "port:small-pack");
    assert_eq!(ports[0].name, "Small Pack");
    assert_eq!(ports[0].home, home.join("ports/small-pack/home"));
    assert_eq!(loads(), before, "listing the instances read a pack whole");

    // The page's read does read it whole, and lists the same packs.
    let read = crate::modpacks::list_in(&home.join("ports"));
    assert!(loads() > before);
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].slug, "small-pack");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn names_stay_unique_and_packs_are_not_copied() {
    let root = scratch("names");
    let (home, data) = (root.join("horizon"), root.join("launcher"));
    player_home(&home);
    create_in(&home, &data, "Survival", None, None).unwrap();
    assert_eq!(
        create_in(&home, &data, "survival", None, None).unwrap_err(),
        "There is already an instance called survival. Choose another name."
    );
    assert_eq!(
        name_taken_with_flag("survival"),
        "There is already an instance called survival. Choose another name. (`--as NAME`)"
    );
    assert!(create_in(&home, &data, "  ", None, None).is_err());
    // Another name with the same folder name gets the next free folder.
    let second = create_in(&home, &data, "Survival!", None, None).unwrap();
    assert_eq!(second.id, "survival-2");
    assert_eq!(second.name, "Survival!");
    assert!(edit_in(&home, &data, "survival-2", |m| m.name =
        Some("SURVIVAL".into()))
    .is_err());
    let port = find_in(&list_in(&home, &data), "small-pack").unwrap();
    assert!(create_in(&home, &data, "Pack copy", Some(&port), None).is_err());
    assert!(!home.join("instances/pack-copy").exists());
    // An empty group is no group.
    let grouped = edit_in(&home, &data, "Survival", |m| m.group = Some(" ".into())).unwrap();
    assert_eq!(grouped.group, None);
    // An import named like an instance: both can still change everything but their names.
    let mut store = Store::load(&data).unwrap();
    store.instances.entry(port.id.clone()).or_default().name = Some("Survival".into());
    store.save(&data).unwrap();
    let launched = edit_in(&home, &data, "survival", |m| {
        m.launch.wrapper = "nice".into()
    })
    .unwrap();
    assert_eq!(launched.launch.wrapper, "nice");
    assert!(edit_in(&home, &data, "survival-2", |m| m.name =
        Some("survival".into()))
    .is_err());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn an_instance_follows_the_players_answers() {
    let root = scratch("follow");
    let (main, own) = (root.join("main"), root.join("own"));
    put(&main.join("options.txt"), "fov:90\n");
    put(&main.join("horizon-player.txt"), "name:Player123\n");
    put(&main.join("telemetry/consent.json"), r#"{"version":1}"#);
    horizon_platform::no_ai::set(&main, true).unwrap();
    put(&own.join("options.txt"), "fov:70\n");
    follow_player(&main, &own);
    assert_eq!(
        fs::read_to_string(own.join("options.txt")).unwrap(),
        "fov:70\n"
    );
    assert_eq!(
        fs::read_to_string(own.join("horizon-player.txt")).unwrap(),
        "name:Player123\n"
    );
    assert_eq!(
        fs::read_to_string(own.join("telemetry/consent.json")).unwrap(),
        r#"{"version":1}"#
    );
    assert!(horizon_platform::no_ai::is_on(&own));
    horizon_platform::no_ai::set(&main, false).unwrap();
    follow_player(&main, &own);
    assert!(!horizon_platform::no_ai::is_on(&own));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn icons_are_a_texture_name_or_a_colour() {
    assert_eq!(Icon::parse("#3FA7D6"), Ok(Icon::Colour("#3fa7d6".into())));
    assert_eq!(
        Icon::parse("grass_block"),
        Ok(Icon::Texture("grass_block".into()))
    );
    for bad in ["#12345", "../x", "Grass", "", "#zzzzzz"] {
        assert!(Icon::parse(bad).is_err(), "{bad}");
    }
    let root = scratch("icon");
    put(
        &root.join("assets/minecraft/textures/item/diamond.png"),
        "png",
    );
    let diamond = Icon::Texture("diamond".into()).texture(&root).unwrap();
    assert!(diamond.ends_with("item/diamond.png"));
    assert_eq!(Icon::Texture("stone".into()).texture(&root), None);
    fs::remove_dir_all(&root).unwrap();
}

/// On Linux, Java's `FileChannel.tryLock` is a record lock, which `flock` alone
/// does not see; the copy takes both, so a Java instance's open world is refused.
#[cfg(target_os = "linux")]
#[test]
fn copying_refuses_a_world_java_has_a_record_lock_on() {
    use std::os::fd::AsRawFd;
    let root = scratch("copy-java-lock");
    let (home, data) = (root.join("home"), root.join("data"));
    player_home(&home);
    let source = create_in(&home, &data, "Source", None, None).unwrap();
    let world = source.home.join("saves/Java");
    fs::create_dir_all(&world).unwrap();
    fs::write(world.join("level.dat"), b"level").unwrap();
    let java = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(world.join("session.lock"))
        .unwrap();
    let whole = libc::flock {
        l_type: libc::F_WRLCK as libc::c_short,
        l_whence: libc::SEEK_SET as libc::c_short,
        l_start: 0,
        l_len: 0,
        l_pid: 0,
    };
    // SAFETY: `java` is open for as long as the call.
    assert_eq!(
        unsafe { libc::fcntl(java.as_raw_fd(), libc::F_OFD_SETLK, &whole) },
        0,
        "java's record lock is taken"
    );
    assert!(
        create_in(&home, &data, "Copy", Some(&source), None).is_err(),
        "java's open world is not copied"
    );
    fs::remove_dir_all(&root).unwrap();
}

/// Copying an instance whose world the game has open is refused instead of
/// copying a world it is still writing, and the copy never carries the lock.
#[test]
fn copying_an_instance_whose_world_the_game_has_open_is_refused() {
    let root = scratch("copy-open-world");
    let (home, data) = (root.join("home"), root.join("data"));
    player_home(&home);
    let source = create_in(&home, &data, "Source", None, None).unwrap();
    let world = source.home.join("saves/World");
    fs::create_dir_all(world.join("region")).unwrap();
    fs::write(world.join("level.dat"), b"level").unwrap();
    fs::write(world.join("region/r.0.0.mca"), [7u8; 64]).unwrap();
    {
        let _game = crate::worlds::lock_world(&world).unwrap();
        assert!(
            create_in(&home, &data, "Copy", Some(&source), None).is_err(),
            "an open world is not copied"
        );
        assert!(
            !list_in(&home, &data).iter().any(|i| i.name == "Copy"),
            "no instance is made"
        );
    }
    let copy = create_in(&home, &data, "Copy", Some(&source), None).unwrap();
    assert_eq!(
        fs::read(copy.home.join("saves/World/level.dat")).unwrap(),
        b"level"
    );
    assert!(
        !copy.home.join("saves/World/session.lock").exists(),
        "the lock file stays out of the copy"
    );
    fs::remove_dir_all(&root).unwrap();
}

/// A duplicate plays the same build as its source: the pin, the
/// native profile and the launch settings come along — otherwise the copy
/// defaults to Nightly and opens the just-copied worlds in another build.
#[test]
fn a_duplicate_keeps_the_build_pin_and_launch_settings() {
    let root = scratch("duplicate-pin");
    let (home, data) = (root.join("home"), root.join("data"));
    player_home(&home);
    let source = create_in(&home, &data, "Source", None, None).unwrap();
    edit_in(&home, &data, "Source", |m| {
        m.version = Some("v0.3.0".into());
        m.native_profile = Some(crate::native_mods::Profile::Optimized);
        m.launch.pre_launch = "echo hi".into();
        m.launch.env.insert("KEY".into(), "value".into());
    })
    .unwrap();
    let source = find_in(&list_in(&home, &data), &source.id).unwrap();
    let copy = create_in(&home, &data, "Copy", Some(&source), None).unwrap();
    assert_eq!(copy.version.as_deref(), Some("v0.3.0"));

    assert_eq!(copy.launch.pre_launch, "echo hi");
    assert_eq!(
        copy.launch.env.get("KEY").map(String::as_str),
        Some("value")
    );
    let saved = Store::load(&data).unwrap();
    assert_eq!(
        saved.instances[&copy.id].native_profile,
        Some(crate::native_mods::Profile::Optimized),
        "the saved native profile is the source's, not the default"
    );
    fs::remove_dir_all(&root).unwrap();
}

/// A failure after the folder was made (here: the store cannot be saved into
/// a read-only data folder) removes it again, instead of leaving an instance
/// the listing picks up as real.
#[cfg(unix)]
#[test]
fn a_failed_create_removes_the_folder_it_made() {
    use std::os::unix::fs::PermissionsExt;
    // Root ignores the read-only mode below, so the save would succeed and
    // this case would test nothing (pattern as in data_location tests).
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    if unsafe { geteuid() } == 0 {
        eprintln!(
            "SKIP a_failed_create_removes_the_folder_it_made: root bypasses chmod;              run as an unprivileged user"
        );
        return;
    }
    let root = scratch("create-cleanup");
    let (home, data) = (root.join("home"), root.join("data"));
    player_home(&home);
    fs::create_dir_all(&data).unwrap();
    let writable = data.clone();
    let result = create_checked_in(&home, &data, "Copy", None, None, |_| {
        fs::set_permissions(&writable, fs::Permissions::from_mode(0o555))
            .expect("data folder made read-only");
        Ok(())
    });
    fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(result.is_err(), "the store save fails: {result:?}");
    assert!(
        !home.join("instances/copy").exists(),
        "the folder made for the failed instance is gone"
    );
    assert!(
        !list_in(&home, &data).iter().any(|i| i.id == "copy"),
        "and no instance is listed for it"
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn an_instance_keeps_its_own_version_until_it_follows_updates_again() {
    let root = scratch("version");
    let (home, data) = (root.join("horizon"), root.join("launcher"));
    player_home(&home);
    create_in(&home, &data, "Old world", None, None).unwrap();
    let pinned = edit_in(&home, &data, "Old world", |m| {
        m.version = Some("v0.1.0".into())
    })
    .unwrap();
    assert_eq!(pinned.version.as_deref(), Some("v0.1.0"));
    // Renaming keeps it; the other instances stay on Latest.
    let renamed = edit_in(&home, &data, "old-world", |m| m.name = Some("Older".into())).unwrap();
    assert_eq!(renamed.version.as_deref(), Some("v0.1.0"));
    assert!(list_in(&home, &data)
        .iter()
        .filter(|i| i.id != "old-world")
        .all(|i| i.version.is_none()));
    let follows = edit_in(&home, &data, "Older", |m| m.version = None).unwrap();
    assert_eq!(follows.version, None);
    fs::remove_dir_all(&root).unwrap();
}

const NOV_21: &str = "nightly-2026-11-21-aaaaaaa";
const NOV_22: &str = "nightly-2026-11-22-bbbbbbb";

fn run_in_home(root: &Path, test: &str, key: &str, value: impl AsRef<std::ffi::OsStr>) {
    assert!(Command::new(std::env::current_exe().unwrap())
        .args(["--include-ignored", "--exact", test])
        .env(key, value)
        .env("HORIZON_LAUNCHER_HOME", root.join("launcher"))
        .env("HORIZON_HOME", root.join("game"))
        .env("HORIZON_LAUNCHER_LOCATION_FILE", root.join("location.json"))
        .status()
        .unwrap()
        .success());
}

fn ran_in_fresh_home(test: &str, key: &str) -> bool {
    if std::env::var_os(key).is_some() {
        return false;
    }
    let root = tempfile::tempdir().unwrap();
    run_in_home(root.path(), test, key, "1");
    true
}

#[test]
fn picker_download_stays_private_until_both_the_file_and_pin_can_be_published() {
    use crate::backend::installation::Pending;
    use horizon_release_sign::{sha256_hex, sums_file};
    const KEY: &str = "HORIZON_TEST_PICKER_DOWNLOAD";
    if std::env::var_os(KEY).is_none() {
        for mode in ["success", "failed-rollback"] {
            let root = tempfile::tempdir().unwrap();
            run_in_home(
                root.path(),
                "instances::tests::picker_download_stays_private_until_both_the_file_and_pin_can_be_published",
                KEY,
                mode,
            );
        }
        return;
    }
    let Some(asset) = backend::ASSET else { return };
    let tag = NOV_22;
    let name = format!("horizon/{}", backend::CLIENT);
    let game = b"release binary";
    let bytes = if asset.ends_with(".tar.gz") {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        let mut header = tar::Header::new_gnu();
        header.set_size(game.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, name, &game[..]).unwrap();
        tar.into_inner().unwrap().finish().unwrap()
    } else {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(game).unwrap();
        zip.finish().unwrap().into_inner()
    };
    let digest = sha256_hex(&bytes);
    let sums = sums_file(&[(asset.into(), digest.clone())]);
    let tags = serde_json::json!([{
        "tag": tag, "title": "Nightly 2026-11-22 · bbbbbbb", "sums": sha256_hex(sums.as_bytes()),
        "files": [{"name": asset, "sha256": digest, "size": bytes.len()}]
    }]);
    let host = crate::dist::tests::serve(vec![
        (format!("{tag}/SHA256SUMS"), sums.into_bytes()),
        (format!("{tag}/{asset}"), bytes),
    ]);
    let keys = crate::dist::tests::Keys::new();
    let listed = keys.snapshot_at(tags, &[&host]);
    let download = || Pending::download_from(tag, &listed, |_| (), &|| Ok(())).unwrap();
    let dir = backend::version_dir(tag);
    {
        let _pending = download();
        assert_eq!(fs::read(dir.join(backend::CLIENT)).unwrap(), game);
        assert!(!backend::installed().iter().any(|t| t == tag));
    }
    assert!(!dir.exists(), "cancellation must permit a retry");
    let old = NOV_21;
    picker_build(old);
    let data = backend::data_dir();
    let home = backend::game_home().join(OWN).join("guarded");
    picker_mod(&home, "leaf", false, "", "");
    put(&home.join("horizon-mods.txt"), "mod.leaf:true\n");
    let local = backend::game_home().join(OWN).join("unpacked");
    put(
        &local.join("horizon-mods/local/horizon-mod.toml"),
        "id='local'\nname='Local'\nversion='1.0.0'\napi='0.2'\ncapabilities=['registries']\n",
    );
    put(&local.join("horizon-mods.txt"), "mod.local:true\n");
    let mut store = Store::load(&data).unwrap();
    for id in ["guarded", "unpacked"] {
        store.instances.entry(id.into()).or_default();
    }
    store.save(&data).unwrap();
    let before = fs::read(data.join(FILE)).unwrap();
    let mut pending = download();
    let resources = backend::resources(tag);
    put(&resources.join("horizon-resources.json"), "{}");
    put(&resources.join("registries.json"), r#"{"registry":{}}"#);
    backend::need_prepared(tag).unwrap();
    let publish = |pending: &mut Pending, stop: &picker::Stop| {
        let _lock = lock_store(&data).unwrap();
        let pin = picker::Pin {
            store: Store::load(&data).unwrap(),
            id: DEFAULT,
            // Exercise a durable pin, including its rollback after publication.
            change: picker::Change::Select(Some(tag.into())),
            stop,
        };
        pending.publish_in(tag, &listed, |p| {
            pin.install(
                tag,
                p,
                &backend::Settings::load_checked()?,
                backend::installed_checked()?,
            )
        })
    };
    let gone = keys.snapshot(serde_json::json!([]));
    assert!(pending
        .publish_in(tag, &gone, |_| panic!("withdrawn build"))
        .is_err());
    let cancelled = picker::Stop::default();
    assert!(cancelled.cancel());
    assert!(publish(&mut pending, &cancelled).is_err());
    assert_eq!(fs::read(data.join(FILE)).unwrap(), before);
    assert!(!backend::is_installed(tag));

    let inject = |failure: &'static str, rollback: bool| {
        backend::installation::STEP.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |step| {
                if matches!(step, "complete" | "picker pin") {
                    let disk = Store::load(&backend::data_dir())?;
                    for id in ["guarded", "unpacked"] {
                        assert_eq!(disk.instances[id].held.on.as_deref(), Some(old));
                    }
                    assert!(disk
                        .instances
                        .get(DEFAULT)
                        .and_then(|m| m.version.as_ref())
                        .is_none());
                    assert_eq!(backend::is_installed(tag), step == "picker pin");
                }
                if step == failure || (rollback && step == "picker restore") {
                    return Err(step.to_owned());
                }
                Ok(())
            }));
        });
    };
    for failure in ["complete", "picker pin", "picker sync"] {
        inject(failure, false);
        assert_eq!(
            publish(&mut pending, &picker::Stop::default()),
            Err(failure.into())
        );
        assert!(!backend::is_installed(tag));
        assert_eq!(fs::read(data.join(FILE)).unwrap(), before);
    }
    if std::env::var(KEY).unwrap() == "failed-rollback" {
        inject("picker sync", true);
        assert_eq!(
            publish(&mut pending, &picker::Stop::default()),
            Err("picker restore".into())
        );
    } else {
        backend::installation::STEP.with(|hook| *hook.borrow_mut() = None);
        publish(&mut pending, &picker::Stop::default()).unwrap();
    }
    drop(pending);
    assert!(backend::is_installed(tag));
    assert!(!dir.join(backend::installation::PICKER_PENDING).exists());
    assert_eq!(selected().version.as_deref(), Some(tag));
    for id in ["guarded", "unpacked"] {
        assert_eq!(find(id).unwrap().resolve_version(None).unwrap(), old);
    }
}

fn picker_build(tag: &str) {
    let dir = backend::version_dir(tag);
    put(&dir.join(backend::COMPLETE), "");
    put(&dir.join(backend::CLIENT), "client");
    put(
        &dir.join("research-lock.json"),
        r#"{"minecraft":{"version":"26.4.1"}}"#,
    );
    let resources = backend::resources(tag);
    put(&resources.join("horizon-resources.json"), "{}");
    put(&resources.join("registries.json"), r#"{"registry":{}}"#);
}

fn picker_choice(tag: &str) -> picker::Choice {
    picker::Choice {
        tag: tag.into(),
        minecraft: Some("26.4.1".into()),
        installed: backend::is_installed(tag),
    }
}

/// Deliver the same queued completion the window acknowledges, intervening
/// *after* preparation and the worker's fit check but before its store edit.
fn picker_run(
    choice: picker::Choice,
    offer: Option<picker::Offer>,
    intervene: impl FnOnce(&picker::Stop),
) -> Result<String, String> {
    picker_run_with(choice, offer, intervene, || {})
}

fn picker_run_with(
    choice: picker::Choice,
    offer: Option<picker::Offer>,
    intervene: impl FnOnce(&picker::Stop),
    setup: impl FnOnce() + Send,
) -> Result<String, String> {
    let instance = selected();
    let request = picker::Request {
        current: instance.resolve_version(None).ok(),
        instance,
        choice,
        offer,
    };
    let stop = picker::Stop::default();
    let (events, rx) = std::sync::mpsc::channel();
    let (messages, _log) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let run = &stop;
        let worker = scope.spawn(move || {
            setup();
            request.run(run, &events, &messages)
        });
        while let Ok(event) = rx.recv() {
            if let picker::Event::Ready(ready) = event {
                intervene(&stop);
                let _ = ready.send(());
                break;
            }
        }
        worker.join().unwrap()
    })
}

#[test]
fn picker_commits_only_the_prepared_choice_for_the_unchanged_instance() {
    const KEY: &str = "HORIZON_TEST_PICKER_SWITCH";
    if std::env::var_os(KEY).is_none() {
        let root = tempfile::tempdir().unwrap();
        run_in_home(
            root.path(),
            "instances::tests::picker_commits_only_the_prepared_choice_for_the_unchanged_instance",
            KEY,
            "1",
        );
        return;
    }
    let home = backend::game_home().join(OWN).join("chosen");
    fs::create_dir_all(&home).unwrap();
    picker_build(NOV_21);
    picker_build(NOV_22);
    let mut settings = backend::Settings {
        instance: Some("chosen".into()),
        ..Default::default()
    };
    settings.save().unwrap();
    pin_installed_version("chosen", Some(NOV_21)).unwrap();
    let versions = backend::data_dir().join(FILE);
    let switches = home.join("horizon-mods.txt");
    put(&switches, "mod.off:false\n");
    let before = fs::read(&versions).unwrap();
    let choose = || picker_choice(NOV_22);

    // Not available in the isolated signed record; never fall back to Latest.
    let gone = picker_choice("nightly-2026-10-10-ccccccc");
    assert!(picker_run(gone, None, |_| panic!("missing build reached commit")).is_err());
    assert_eq!(fs::read(&versions).unwrap(), before);

    // A real preparation attempt fails before starting a process: no pins for the jars.
    backend::unprepare(NOV_22).unwrap();
    assert!(picker_run(choose(), None, |_| panic!(
        "failed preparation reached commit"
    ))
    .is_err());
    assert_eq!(fs::read(&versions).unwrap(), before);
    picker_build(NOV_22);

    assert!(picker_run(choose(), None, |stop| assert!(stop.cancel())).is_err());
    assert_eq!(fs::read(&versions).unwrap(), before);
    assert!(picker_run(choose(), None, |_| put(&switches, "mod.new:true\n")).is_err());
    assert_eq!(fs::read(&versions).unwrap(), before);
    assert_eq!(fs::read_to_string(&switches).unwrap(), "mod.new:true\n");
    put(&switches, "mod.off:false\n");

    assert!(picker_run(choose(), None, |_| {
        settings.instance = None;
        settings.save().unwrap();
    })
    .is_err());
    assert_eq!(fs::read(&versions).unwrap(), before);
    settings.instance = Some("chosen".into());
    settings.save().unwrap();

    assert!(picker_run(choose(), None, |_| {
        pin_installed_version("chosen", None).unwrap();
    })
    .is_err());
    assert_eq!(selected().version, None, "a later user choice wins");
    pin_installed_version("chosen", Some(NOV_21)).unwrap();

    // Same id, different instance identity.
    assert!(picker_run(choose(), None, |_| {
        fs::remove_file(home.join(IDENTITY)).unwrap();
        ensure_identity(&home).unwrap();
    })
    .is_err());
    assert_eq!(fs::read(&versions).unwrap(), before);
    assert!(picker_run(choose(), None, |_| {
        fs::remove_file(backend::version_dir(NOV_22).join(backend::COMPLETE)).unwrap();
    })
    .is_err());
    assert_eq!(fs::read(&versions).unwrap(), before);
    picker_build(NOV_22);

    // A real removal can win after the last file checks (the version lock
    // alone does not exclude it), but not between store validation and pin.
    const OLDER: &str = "nightly-2026-11-18-ddddddd";
    picker_build(OLDER);
    let result = picker_run_with(
        picker_choice(OLDER),
        None,
        |_| (),
        || {
            backend::installation::STEP.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(|step| {
                    if step == "picker before store lock" {
                        backend::remove(OLDER).unwrap();
                    }
                    Ok(())
                }));
            });
        },
    );
    assert!(!backend::is_installed(OLDER));
    assert_eq!(result, Err(backend::version_gone(OLDER)));
    assert_eq!(fs::read(&versions).unwrap(), before);

    let global = backend::data_dir().join("settings.json");
    let original = fs::read(&global).unwrap();
    assert_eq!(picker_run(choose(), None, |_| ()).unwrap(), NOV_22);
    assert_eq!(selected().version, None, "Latest follows Horizon");
    assert_eq!(selected().resolve_version(None).unwrap(), NOV_22);
    assert_eq!(find(DEFAULT).unwrap().version, None);
    assert_eq!(fs::read(global).unwrap(), original);
    assert_eq!(fs::read_to_string(&switches).unwrap(), "mod.off:false\n");
}

#[test]
fn picker_keeps_a_missing_hold_until_recovery_or_reinstallation() {
    const KEY: &str = "HORIZON_TEST_PICKER_HELD";
    if std::env::var_os(KEY).is_none() {
        let root = tempfile::tempdir().unwrap();
        run_in_home(
            root.path(),
            "instances::tests::picker_keeps_a_missing_hold_until_recovery_or_reinstallation",
            KEY,
            "1",
        );
        return;
    }
    let on = "nightly-2026-11-22-aaaaaaa";
    picker_build(NOV_21);
    picker_build(NOV_22);
    let data = backend::data_dir();
    let mut store = Store::load(&data).unwrap();
    store.instances.entry(DEFAULT.into()).or_default().held.on = Some(on.into());
    store.save(&data).unwrap();
    let before = fs::read(data.join(FILE)).unwrap();
    // No publication times distinguish the two builds of November 22.
    // A different, older target must not inherit the question's consent.
    assert!(picker_run(picker_choice(NOV_21), None, |_| ()).is_err());
    assert_eq!(fs::read(data.join(FILE)).unwrap(), before);
    picker_run(picker_choice(NOV_22), None, |_| ()).unwrap();
    assert_eq!(
        selected().held_back(&backend::installed(), None),
        Some((on.into(), NOV_22.into()))
    );
    assert_eq!(fs::read(data.join(FILE)).unwrap(), before);
    picker_build(on);
    picker_run(picker_choice(on), None, |_| ()).unwrap();
    let restored = selected();
    assert_eq!(restored.resolve_version(None).unwrap(), on);
    assert!(restored.follows_horizon());
    assert_eq!(restored.held.on.as_deref(), Some(on));
}

fn picker_mod(home: &Path, id: &str, native: bool, extra: &str, source: &str) -> PathBuf {
    let folder = if native {
        crate::native_mods::INSTALLED
    } else {
        "horizon-mods"
    };
    let path = home.join(folder).join(format!("{id}.hmod"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    let mut add = |name: &str, text: &str| {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    };
    let mut manifest = format!(
        "id = '{id}'\nname = '{id}'\nversion = '1.0.0'\napi = '0.2'\ncapabilities = ['registries']\n{extra}\n"
    );
    if native {
        manifest += &format!(
            "[native]\ngame = '26.4.1'\nhorizon = '{}'\nmixins = '{}'\n",
            "a".repeat(40),
            "b".repeat(40),
        );
        add(
            "Cargo.toml",
            &format!("[package]\nname='{id}'\nversion='1.0.0'\n"),
        );
        add("src/lib.rs", source);
    }
    add("horizon-mod.toml", &manifest);
    zip.finish().unwrap();
    path
}

#[test]
fn picker_offer_requires_the_actual_enabled_artifacts_and_every_dependency() {
    const KEY: &str = "HORIZON_TEST_PICKER_FIT";
    if std::env::var_os(KEY).is_none() {
        let root = tempfile::tempdir().unwrap();
        run_in_home(
            root.path(),
            "instances::tests::picker_offer_requires_the_actual_enabled_artifacts_and_every_dependency",
            KEY,
            "1",
        );
        return;
    }
    use crate::browser::horizon::wanted::Wanted;
    let home = backend::game_home();
    let switches = home.join("horizon-mods.txt");
    picker_mod(&home, "leaf", false, "[dependencies]\nbase = '^1'", "");
    picker_mod(&home, "base", false, "", "");
    put(&switches, "mod.leaf:true\nmod.base:false\n");
    assert!(Wanted::load(&home).is_err());
    put(&switches, "mod.leaf:true\nmod.base:true\n");
    let first = Wanted::load(&home).unwrap();
    picker_mod(&home, "leaf", false, "[dependencies]\nbase = '^2'", "");
    assert!(Wanted::load(&home).is_err());
    picker_mod(&home, "leaf", false, "[dependencies]\nbase = '>=1'", "");
    assert!(
        !first.unchanged(&home).unwrap(),
        "same version, different package"
    );
    put(&switches, "mod.leaf:true\nmod.leaf:false\nmod.base:true\n");
    assert!(Wanted::load(&home).is_err());

    let folder = home.join("horizon-mods").join("local");
    put(&switches, "mod.local:true\n");
    let fingerprint = || crate::native_status::picker_fingerprint(&home, Some(NOV_21));
    let absent = fingerprint();
    put(
        &folder.join("horizon-mod.toml"),
        "id='local'\nname='Local'\nversion='1.0.0'\napi='0.2'\ncapabilities=['registries']\n",
    );
    let project = fingerprint();
    assert_ne!(absent, project);
    let unpacked = Wanted::load(&home).unwrap();
    let uses = folder.join("uses.json");
    put(&uses, "[]");
    assert_ne!(project, fingerprint());
    assert!(!unpacked.unchanged(&home).unwrap());
    let stamped = Wanted::load(&home).unwrap();
    put(&uses, "{}");
    assert!(
        !stamped.unchanged(&home).unwrap(),
        "same size, different uses table"
    );
    fs::remove_file(uses).unwrap();
    assert!(unpacked.unchanged(&home).unwrap());
    let content = folder.join("data/local/test.json");
    put(&content, "{}");
    let existing = fingerprint();
    put(&content, "{\"new\":true}");
    assert_ne!(fingerprint(), existing);
    fs::remove_dir_all(&folder).unwrap();
    assert_eq!(fingerprint(), absent);
    let source = picker_mod(&home, "tools", true, "", "fn first() {}");
    let digest = crate::native_status::digest_of_archive(&source).unwrap();
    let names = ["native-before", "native-expired"];
    picker_build(NOV_21);
    let record = |tag: &str, digest: &str| {
        picker_build(tag);
        let dir = backend::version_dir(tag);
        put(&dir.join("tools.so"), "abc");
        put(
            &dir.join("native-mods.json"),
            &serde_json::json!({
                "base": NOV_21, "target":"client", "horizon":"a".repeat(40), "left_out":[],
                "mods":[{"id":"tools","version":"1.0.0","sha256":digest}],
                "libraries":[{
                    "file":"tools.so", "mod":"tools", "kind":"mod",
                    "identity":format!("{} tools 1.0.0 {}", "a".repeat(40), crate::rust_toolchain::VERSION),
                    "sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
                }]
            })
            .to_string(),
        );
    };
    record(names[0], &"0".repeat(64));
    record(names[1], &digest);
    pin_installed_version(DEFAULT, Some(names[0])).unwrap();
    let choices = names.map(picker_choice);
    let suggest = || picker::suggest(&home, &choices, Some(names[0]), &picker::Stop::default());
    put(&switches, "mod.tools:true\nmod.leaf:true\nmod.base:false\n");
    assert!(
        suggest().is_none(),
        "a native match cannot excuse a missing dependency"
    );
    put(&switches, "mod.tools:false\n");
    assert!(suggest().is_none());
    put(&switches, "mod.tools:true\nmod.leaf:false\n");
    let offered = suggest().unwrap();
    assert_eq!(offered.choice.tag, names[1]);
    assert_eq!(selected().version.as_deref(), Some(names[0]));
    let before = fs::read(&switches).unwrap();
    picker_mod(&home, "tools", true, "", "fn changed() {}");
    assert!(
        picker_run(offered.choice.clone(), Some(offered), |_| panic!(
            "stale offer"
        ))
        .is_err()
    );
    assert_eq!(selected().version.as_deref(), Some(names[0]));
    assert!(suggest().is_none());
    let digest = crate::native_status::digest_of_archive(&source).unwrap();
    record(names[1], &digest);
    let offer = suggest().unwrap();
    let library = backend::version_dir(names[1]).join("tools.so");
    assert!(picker_run(offer.choice.clone(), Some(offer), |_| {
        fs::remove_file(&library).unwrap();
    })
    .is_err());
    assert_eq!(selected().version.as_deref(), Some(names[0]));
    assert!(suggest().is_none(), "the library is missing");
    put(&library, "xyz");
    assert!(suggest().is_none(), "the library has different bytes");
    put(&library, "abc");
    let offer = suggest().unwrap();
    assert_eq!(
        picker_run(offer.choice.clone(), Some(offer), |_| ()).unwrap(),
        names[1]
    );
    assert_eq!(selected().version.as_deref(), Some(names[1]));
    assert_eq!(fs::read(&switches).unwrap(), before);
}

#[test]
fn isolated_selection_leaves_an_unfinished_install_and_player_files_alone() {
    if std::env::var_os("HORIZON_TEST_ISOLATED_SELECTION").is_none() {
        let root = tempfile::tempdir().unwrap();
        run_in_home(
            root.path(),
            "instances::tests::isolated_selection_leaves_an_unfinished_install_and_player_files_alone",
            "HORIZON_TEST_ISOLATED_SELECTION", "1",
        );
        return;
    }
    let home = backend::game_home().join(OWN).join("example");
    put(&home.join(horizon_platform::no_ai::FILE), "noAi:true\n");
    assert!(for_isolated_launch(Some("example")).is_err());
    put(&home.join(horizon_platform::no_ai::FILE), "noAi:false\n");
    assert_eq!(for_isolated_launch(Some("example")).unwrap().home, home);
    put(
        &home.join("mod-browser/downloads/in-progress/payload"),
        "untouched",
    );
    put(
        &home.join("mod-browser/pending/moves.json"),
        r#"[{"new":"mods/new.jar"}]"#,
    );
    let before = files(&home);
    assert!(for_isolated_launch(Some("example")).is_err());
    backend::Settings {
        instance: Some("example".into()),
        ..backend::Settings::default()
    }
    .save()
    .unwrap();
    assert_eq!(for_control_discovery().unwrap().home, home);
    assert_eq!(files(&home), before);

    put(&backend::version_dir(NOV_21).join(backend::COMPLETE), "");
    let handoff = backend::hold_agent_build(NOV_21).unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(
            backend::versions_dir()
                .join(".locks")
                .join(format!("{NOV_21}.lock")),
        )
        .unwrap();
    assert!(lock.try_lock().is_err());
    drop(handoff);
    lock.try_lock().unwrap();
}

#[test]
fn use_version_pins_only_the_selected_horizon_instance_and_newest_clears_it() {
    let Some(root) = std::env::var_os("HORIZON_TEST_USE_VERSION") else {
        let root = tempfile::tempdir().unwrap();
        run_in_home(root.path(), "instances::tests::use_version_pins_only_the_selected_horizon_instance_and_newest_clears_it", "HORIZON_TEST_USE_VERSION", root.path());
        return;
    };
    let root = PathBuf::from(root);
    fs::create_dir_all(root.join("game").join(OWN).join("selected")).unwrap();
    for tag in [NOV_21, NOV_22] {
        put(&backend::version_dir(tag).join(backend::COMPLETE), "");
    }
    let settings = backend::Settings {
        instance: Some("selected".into()),
        selected: Some(NOV_21.into()),
        ..backend::Settings::default()
    };
    settings.save().unwrap();
    let settings_file = backend::data_dir().join("settings.json");
    let before = fs::read(&settings_file).unwrap();

    assert_eq!(selected().resolve_version(None).unwrap(), NOV_22);
    assert!(backend::remove_version(NOV_22)
        .unwrap_err()
        .contains("Horizon"));
    assert!(backend::version_dir(NOV_22)
        .join(backend::COMPLETE)
        .is_file());
    use_version(NOV_21).unwrap();
    assert_eq!(selected().version.as_deref(), Some(NOV_21));
    assert_eq!(selected().resolve_version(None).unwrap(), NOV_21);
    assert!(backend::remove_version(NOV_21)
        .unwrap_err()
        .contains("selected"));
    fs::create_dir_all(root.join("game").join(OWN).join(nightly::INSTANCE)).unwrap();
    edit(nightly::INSTANCE, |meta| meta.version = Some(NOV_21.into())).unwrap();
    backend::mark_auto_installed(NOV_21).unwrap();
    nightly::after_update(NOV_22);
    assert_eq!(
        find(nightly::INSTANCE).unwrap().version.as_deref(),
        Some(NOV_21)
    );
    assert!(backend::installed().iter().any(|tag| tag == NOV_21));
    assert_eq!(find(DEFAULT).unwrap().version, None);
    use_version(NOV_22).unwrap();
    assert_eq!(selected().version, None);

    edit("selected", |meta| meta.java = Some(JavaGame::default())).unwrap();
    use_version(NOV_21).unwrap();
    assert_eq!(selected().version, None);

    // The window still shows Horizon while another launcher selected the Java instance.
    use_version_for(DEFAULT, NOV_21).unwrap();
    assert_eq!(find(DEFAULT).unwrap().version.as_deref(), Some(NOV_21));
    assert_eq!(selected().id, "selected");
    assert_eq!(selected().version, None);
    assert_eq!(fs::read(settings_file).unwrap(), before);
}

#[test]
fn migration_leaves_both_files_untouched_when_version_or_instance_data_cannot_be_read() {
    if std::env::var_os("HORIZON_TEST_MIGRATION_READ").is_none() {
        let root = tempfile::tempdir().unwrap();
        run_in_home(root.path(), "instances::tests::migration_leaves_both_files_untouched_when_version_or_instance_data_cannot_be_read", "HORIZON_TEST_MIGRATION_READ", root.path());
        return;
    }
    let data = backend::data_dir();
    let settings = data.join("settings.json");
    let instances = data.join(FILE);
    let old_settings = format!(r#"{{"selected":"{NOV_21}","following":null}}"#);
    put(&settings, &old_settings);
    for tag in [NOV_21, NOV_22] {
        put(&backend::version_dir(tag).join(backend::COMPLETE), "");
    }

    put(&instances, r#"{"instances":{"horizon":"incomplete"}"#);
    let corrupt = fs::read(&instances).unwrap();
    assert!(absorb_held_selection().unwrap_err().contains(FILE));
    assert_eq!(fs::read(&instances).unwrap(), corrupt);
    assert_eq!(fs::read_to_string(&settings).unwrap(), old_settings);

    fs::remove_file(&instances).unwrap();
    fs::create_dir(&instances).unwrap();
    assert!(absorb_held_selection().unwrap_err().contains(FILE));
    assert!(instances.is_dir());
    assert_eq!(fs::read_to_string(&settings).unwrap(), old_settings);

    fs::remove_dir(&instances).unwrap();
    let saved = r#"{"instances":{"horizon":{"name":"Keep this name"}}}"#;
    put(&instances, saved);
    let versions = data.join("versions");
    fs::rename(&versions, data.join("versions-kept")).unwrap();
    put(&versions, "not a readable directory");
    assert!(absorb_held_selection().unwrap_err().contains("versions"));
    assert_eq!(fs::read_to_string(&instances).unwrap(), saved);
    assert_eq!(fs::read_to_string(&settings).unwrap(), old_settings);

    fs::remove_file(&versions).unwrap();
    fs::rename(data.join("versions-kept"), &versions).unwrap();
    let game = backend::game_home();
    // Joined part by part: the errors name the path with the platform's separators.
    let port = game.join("ports").join("family-pack").join("pack.json");
    let registry = game.join("horizon-packs").join("quiet").join("pack.json");
    put(&game.join("ports/downloads/old.mrpack"), "legacy download");
    fs::create_dir_all(game.join("horizon-packs/unfinished")).unwrap();
    fs::create_dir_all(game.join("instances/empty")).unwrap();
    put(&port, "broken Java pack");
    assert!(modpacks::listed_checked_in(&game.join("ports"))
        .err()
        .unwrap()
        .contains(&port.display().to_string()));
    assert!(absorb_held_selection()
        .unwrap_err()
        .contains(&port.display().to_string()));
    assert_eq!(fs::read_to_string(&instances).unwrap(), saved);
    assert_eq!(fs::read_to_string(&settings).unwrap(), old_settings);

    let manifest = horizon_port_pack::import::Pack {
        name: "Family pack".into(),
        ..Default::default()
    };
    put(&port, &serde_json::to_string(&manifest).unwrap());
    let listed = modpacks::listed_checked_in(&game.join("ports")).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].slug, "family-pack");

    put(&registry, "broken registry pack");
    assert!(registry_pack::list_checked_in(&game.join("horizon-packs"))
        .unwrap_err()
        .contains(&registry.display().to_string()));
    assert!(absorb_held_selection()
        .unwrap_err()
        .contains(&registry.display().to_string()));
    assert_eq!(fs::read_to_string(&instances).unwrap(), saved);
    assert_eq!(fs::read_to_string(&settings).unwrap(), old_settings);

    put(
        &registry,
        r#"{"id":"quiet","name":"Quiet","version":"1.0","sha256":"00","mods":[]}"#,
    );
    let listed = registry_pack::list_checked_in(&game.join("horizon-packs")).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "quiet");
    absorb_held_selection().unwrap();
    assert!(backend::Settings::load().instance_versions_migrated);
    for id in ["port:family-pack", "pack:quiet"] {
        assert_eq!(find(id).unwrap().version.as_deref(), Some(NOV_21));
    }
}

#[test]
fn migration_preserves_held_builds_and_is_safe_to_retry_before_settings_save() {
    let root = tempfile::tempdir().unwrap();
    let (game, data) = (root.path().join("game"), root.path().join("launcher"));
    for id in ["latest", "pinned", "java", "stable"] {
        fs::create_dir_all(game.join(OWN).join(id)).unwrap();
    }
    edit_in(&game, &data, "pinned", |meta| {
        meta.version = Some("v0.2.97".into())
    })
    .unwrap();
    edit_in(&game, &data, "java", |meta| {
        meta.java = Some(JavaGame::default())
    })
    .unwrap();
    let mut saved: serde_json::Value =
        serde_json::from_slice(&fs::read(data.join(FILE)).unwrap()).unwrap();
    saved["instances"]["stable"] = serde_json::json!({"channel":"stable"});
    fs::write(data.join(FILE), saved.to_string()).unwrap();

    let installed = [NOV_22, NOV_21, "v0.2.97"].map(String::from);
    let legacy = format!(r#"{{"selected":"{NOV_21}","following":null}}"#);
    let mut settings = backend::Settings::parse(&legacy);
    absorb_held_selection_in(&game, &data, &installed, &mut settings).unwrap();
    let instance = |id| find_in(&list_in(&game, &data), id).unwrap();
    for id in [DEFAULT, "latest", "stable"] {
        assert_eq!(instance(id).version.as_deref(), Some(NOV_21));
    }
    assert_eq!(instance("pinned").version.as_deref(), Some("v0.2.97"));
    assert_eq!(instance("java").version, None);
    let migrated = serde_json::to_string(&settings).unwrap();
    assert_eq!(settings.selected.as_deref(), Some(NOV_22));
    assert_eq!(settings.following.as_deref(), Some(NOV_22));

    let pins = fs::read(data.join(FILE)).unwrap();
    // An interruption after writing pins, with the old settings still on disk.
    let mut retried = backend::Settings::parse(&legacy);
    absorb_held_selection_in(&game, &data, &installed, &mut retried).unwrap();
    assert_eq!(serde_json::to_string(&retried).unwrap(), migrated);

    let mut saved = backend::Settings::parse(&migrated);
    absorb_held_selection_in(&game, &data, &installed, &mut saved).unwrap();
    assert_eq!(serde_json::to_string(&saved).unwrap(), migrated);
    assert_eq!(fs::read(data.join(FILE)).unwrap(), pins);
}

#[test]
fn migration_keeps_a_legacy_follower_on_latest_as_new_builds_arrive() {
    let root = tempfile::tempdir().unwrap();
    let (game, data) = (root.path().join("game"), root.path().join("launcher"));
    let installed = [NOV_21.to_owned()];
    let mut settings = backend::Settings::parse(&format!(r#"{{"selected":"{NOV_21}"}}"#));
    absorb_held_selection_in(&game, &data, &installed, &mut settings).unwrap();
    assert_eq!(settings.following.as_deref(), Some(NOV_21));
    assert!(!data.join(FILE).exists());

    let installed = [NOV_22, NOV_21].map(String::from);
    absorb_held_selection_in(&game, &data, &installed, &mut settings).unwrap();
    assert!(!data.join(FILE).exists());
    let default = &list_in(&game, &data)[0];
    assert_eq!(
        default
            .installed_version(&installed, settings.selected.as_deref())
            .as_deref(),
        Some(NOV_22)
    );
}

#[test]
fn a_manual_install_for_java_does_not_create_an_instance_identity() {
    if ran_in_fresh_home(
        "instances::tests::a_manual_install_for_java_does_not_create_an_instance_identity",
        "HORIZON_TEST_JAVA_INSTALL",
    ) {
        return;
    }
    let java = create_java("Java", "26.3").unwrap();
    let target = manual_install_target(java.id).unwrap();
    assert!(target.identity.is_none());
    assert!(!java.work.join(IDENTITY).exists());
}

#[test]
fn a_registry_pack_copy_cannot_take_over_the_saved_home_or_play() {
    if ran_in_fresh_home(
        "instances::tests::a_registry_pack_copy_cannot_take_over_the_saved_home_or_play",
        "HORIZON_TEST_PACK_COPY_HOME",
    ) {
        return;
    }
    let game = backend::game_home();
    player_home(&game);
    let original = game.join("horizon-packs/cozy");
    let copy = game.join("horizon-packs/aaa");
    let id = "pack:cozy";
    select(id).unwrap();
    assert_eq!(selected().work, original);
    put(
        &copy.join("pack.json"),
        r#"{"id":"cozy","name":"AAA","version":"1.0.0","sha256":"00","mods":[]}"#,
    );
    put(&copy.join("home/saves/Copy/level.dat"), "copy");
    assert_eq!(selected().work, original);
    assert_eq!(select(id).unwrap().work, original);
    assert!(select("AAA").is_err());
    assert_eq!(for_launch_id(id).unwrap().work, original);
    assert_eq!(for_launch(None).unwrap().work, original);
    fs::rename(&original, game.join("saved-outside-packs")).unwrap();
    assert_ne!(selected().work, copy);
    assert!(select(id).is_err());
    assert!(for_launch_id(id).is_err());
    assert!(for_launch(None).is_err());
    assert_eq!(pack_for_launch(&copy).unwrap().work, copy);
}

#[test]
fn a_copy_is_not_the_fallback_when_the_default_is_hidden() {
    if ran_in_fresh_home(
        "instances::tests::a_copy_is_not_the_fallback_when_the_default_is_hidden",
        "HORIZON_TEST_COPY_FALLBACK",
    ) {
        return;
    }
    let game = backend::game_home();
    let packs = game.join("horizon-packs");
    for (folder, name) in [("aaa", "AAA"), ("cozy", "Cozy")] {
        put(
            &packs.join(folder).join("pack.json"),
            &format!(
                r#"{{"id":"cozy","name":"{name}","version":"1.0.0","sha256":"00","mods":[]}}"#
            ),
        );
        put(&packs.join(folder).join("home/options.txt"), "");
    }
    delete(DEFAULT).unwrap();
    select_id(None).unwrap();
    assert_eq!(selected().work, packs.join("cozy"));
    assert_eq!(for_launch(None).unwrap().work, packs.join("cozy"));
    fs::rename(packs.join("cozy"), game.join("outside")).unwrap();
    assert_eq!(selected().id, DEFAULT);
    assert_eq!(for_launch(None).unwrap().id, DEFAULT);
    assert!(delete(DEFAULT).is_err());
    assert_eq!(
        pack_for_launch(&packs.join("aaa")).unwrap().work,
        packs.join("aaa")
    );
}

#[test]
fn pack_play_uses_its_pin_and_refuses_an_unreadable_manifest() {
    if ran_in_fresh_home(
        "instances::tests::pack_play_uses_its_pin_and_refuses_an_unreadable_manifest",
        "HORIZON_TEST_PACK_PLAY",
    ) {
        return;
    }
    let game = backend::game_home();
    let port = game.join("ports/family");
    let registry = game.join("horizon-packs/quiet");
    let java_pack = horizon_port_pack::import::Pack {
        name: "Family".into(),
        ..Default::default()
    };
    let manifests = [
        (
            &port,
            "port:family",
            serde_json::to_string(&java_pack).unwrap(),
        ),
        (
            &registry,
            "pack:quiet",
            r#"{"id":"quiet","name":"Quiet","version":"1.0","sha256":"00","mods":[]}"#.into(),
        ),
    ];
    for tag in [NOV_21, NOV_22] {
        put(&backend::version_dir(tag).join(backend::COMPLETE), "");
    }
    for (work, id, manifest) in &manifests {
        put(&work.join("pack.json"), manifest);
        use_version_for(id, NOV_21).unwrap();
    }
    assert_eq!(
        for_launch_id(DEFAULT)
            .unwrap()
            .resolve_version(None)
            .unwrap(),
        NOV_22
    );
    for (work, _, text) in manifests {
        assert_eq!(
            pack_for_launch(work)
                .unwrap()
                .resolve_version(None)
                .unwrap(),
            NOV_21
        );
        let manifest = work.join("pack.json");
        put(&manifest, "{broken");
        assert!(pack_for_launch(work)
            .unwrap_err()
            .contains(&manifest.display().to_string()));
        let mut cmd = Command::new("fixture");
        assert!(modpacks::apply_profile(&mut cmd, work)
            .unwrap_err()
            .contains(&manifest.display().to_string()));
        assert!(cmd.get_current_dir().is_none());
        fs::remove_file(&manifest).unwrap();
        assert!(pack_for_launch(work)
            .unwrap_err()
            .contains(&manifest.display().to_string()));
        put(&manifest, &text);
    }
}

#[test]
fn creating_with_a_stale_pin_does_not_publish_an_instance_or_copy_its_worlds() {
    if ran_in_fresh_home("instances::tests::creating_with_a_stale_pin_does_not_publish_an_instance_or_copy_its_worlds", "HORIZON_TEST_CREATE_PIN") {
        return;
    }
    let game = backend::game_home();
    let world = Path::new("saves/Family/level.dat");
    put(&game.join(world), "existing world");
    let older = backend::version_dir(NOV_21);
    put(&older.join(backend::COMPLETE), "");
    put(&older.join(backend::CLIENT), "pre-holder game");
    put(&backend::version_dir(NOV_22).join(backend::COMPLETE), "");
    let source = find(DEFAULT).unwrap();
    assert!(backend::installed().contains(&NOV_21.into()));
    backend::remove_version(NOV_21).unwrap();

    let create = |downloading| {
        create_with_installation(
            "Family copy",
            Some(&source.id),
            Some(NOV_21.into()),
            downloading,
        )
    };
    assert!(create(None).unwrap_err().contains(NOV_21));
    assert!(!game.join(OWN).exists());
    assert!(!backend::data_dir().join(FILE).exists());
    assert_eq!(
        fs::read_to_string(game.join(world)).unwrap(),
        "existing world"
    );

    let made = create(Some(NOV_21)).unwrap();
    assert_eq!(made.version.as_deref(), Some(NOV_21));
    assert!(made.home.join(world).is_file());
    assert_eq!(find(&made.id).unwrap().version.as_deref(), Some(NOV_21));
}

#[test]
fn installation_edit_refuses_a_deleted_build_unless_a_download_is_ready() {
    if ran_in_fresh_home(
        "instances::tests::installation_edit_refuses_a_deleted_build_unless_a_download_is_ready",
        "HORIZON_TEST_INSTALLATION_EDIT",
    ) {
        return;
    }
    let older = backend::version_dir(NOV_21);
    put(&older.join(backend::COMPLETE), "");
    put(&older.join(backend::CLIENT), "pre-holder game");
    put(&backend::version_dir(NOV_22).join(backend::COMPLETE), "");
    let instance = create_java("Switching", "26.3").unwrap();
    let save = |meta: &mut Meta| {
        Plays::Horizon.apply_to(meta);
        meta.version = Some(NOV_21.into());
    };
    assert!(backend::installed().contains(&NOV_21.into()));
    backend::remove_version(NOV_21).unwrap();
    let store = backend::data_dir().join(FILE);
    let saved = fs::read(&store).unwrap();

    let error = edit_installation(&instance.id, None, save).unwrap_err();
    assert!(error.contains(NOV_21));
    assert_eq!(fs::read(&store).unwrap(), saved);
    assert!(for_launch_id(&instance.id).unwrap().java.is_some());

    let pending = edit_installation(&instance.id, Some(NOV_21), save).unwrap();
    assert!(pending.java.is_none());
    assert_eq!(pending.version.as_deref(), Some(NOV_21));
}

#[test]
fn a_saved_last_run_that_cannot_be_a_time_is_left_out() {
    let root = scratch("last-run");
    let (home, data) = (root.join("home"), root.join("data"));
    fs::create_dir_all(home.join(OWN).join("skyblock")).unwrap();
    fs::create_dir_all(&data).unwrap();
    for secs in [u64::MAX, i64::MAX as u64, 253_402_300_800] {
        let text = format!(r#"{{"instances":{{"skyblock":{{"last_played":{secs}}}}}}}"#);
        fs::write(data.join(FILE), text).unwrap();
        let all = list_in(&home, &data);
        assert_eq!(find_in(&all, "skyblock").unwrap().last_played, None);
    }
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn play_time_adds_up_per_instance_and_survives_a_rename() {
    let root = scratch("play-time");
    let (home, data) = (root.join("home"), root.join("data"));
    fs::create_dir_all(home.join(OWN).join("skyblock")).unwrap();
    let ended = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    record_play_in(&data, "skyblock", Duration::from_secs(25 * 60 + 10), ended).unwrap();
    edit_in(&home, &data, "skyblock", |m| m.name = Some("Sky".into())).unwrap();
    let later = ended + Duration::from_secs(3600);
    record_play_in(&data, "skyblock", Duration::from_secs(40 * 60), later).unwrap();
    let all = list_in(&home, &data);
    let sky = find_in(&all, "Sky").unwrap();
    assert_eq!(sky.played, Duration::from_secs(65 * 60 + 10));
    assert_eq!(sky.last_played, Some(later));
    let default = find_in(&all, DEFAULT).unwrap();
    assert_eq!(
        (default.played, default.last_played),
        (Duration::ZERO, None)
    );
    // Never played: nothing written for it.
    let text = fs::read_to_string(data.join(FILE)).unwrap();
    assert!(!text.contains("horizon"), "{text}");
    fs::remove_dir_all(&root).unwrap();
}

/// The total counts every instance, listed or not, and keeps the time of one deleted in the
/// launcher or by hand; each is counted once however often the list is read.
#[test]
fn the_total_play_time_outlives_the_instances() {
    let root = scratch("play-time-total");
    let (home, data, trash) = (root.join("home"), root.join("data"), root.join("trash"));
    player_home(&home);
    let to_trash = |p: &Path| crate::desktop_seams::to_folder(p, &trash);
    let total = || total_played_in(&data).as_secs();
    assert_eq!(total(), 0);
    create_in(&home, &data, "Survival", None, None).unwrap();
    let creative = create_in(&home, &data, "Creative", None, None).unwrap();
    for (id, secs) in [(DEFAULT, 1), ("survival", 20), ("creative", 300)] {
        record_play_in(&data, id, Duration::from_secs(secs), UNIX_EPOCH).unwrap();
    }
    assert_eq!(total(), 321);
    let saved = || fs::read_to_string(data.join(FILE)).unwrap();
    assert!(!saved().contains("gone_secs"), "{}", saved());

    let (_, stored) = delete_in(&home, &data, "survival", &to_trash).unwrap();
    stored.unwrap();
    assert_eq!(total(), 321);
    fs::remove_dir_all(&creative.home).unwrap();
    for _ in 0..2 {
        assert!(find_in(&list_in(&home, &data), "Creative").is_err());
        assert_eq!(total(), 321);
    }
    // A new instance by the old name starts from nothing.
    let again = create_in(&home, &data, "Survival", None, None).unwrap();
    assert_eq!(
        (again.id.as_str(), again.played),
        ("survival", Duration::ZERO)
    );
    assert_eq!(total(), 321);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn play_time_reads_as_minutes_then_hours() {
    let t = |s| play_time(Duration::from_secs(s));
    assert_eq!(t(59), "under a minute");
    assert_eq!(t(12 * 60 + 59), "12 min");
    assert_eq!(t(3 * 3600 + 5 * 60), "3 h 05 min");
    assert_eq!(t(140 * 3600 + 7 * 60), "140 h");
}

/// A Java instance: an empty folder of its own (the real game keeps its own options), its
/// version in instances.json, kept by a copy, and refused by Play until the launcher starts
/// the real game; Horizon instances' entries stay as they were.
#[test]
fn a_java_instance_plays_one_minecraft_version_in_its_own_folder() {
    let root = scratch("java");
    let (home, data) = (root.join("horizon"), root.join("launcher"));
    player_home(&home);
    let java = create_in(&home, &data, "Vanilla 1.21.4", None, Some("1.21.4")).unwrap();
    assert_eq!(java.home, home.join(OWN).join("vanilla-1-21-4"));
    assert_eq!(fs::read_dir(&java.home).unwrap().count(), 0);
    assert_eq!(java.java.as_ref().unwrap().minecraft, "1.21.4");
    let copy = create_in(&home, &data, "Second", Some(&java), None).unwrap();
    assert_eq!(copy.java, java.java);
    let horizon = create_in(&home, &data, "Horizon two", None, None).unwrap();
    assert_eq!(horizon.java, None);
    // Home offers Horizon's updates to a Horizon instance only, never to a Java one (#18394).
    assert!(horizon.follows_horizon());
    assert!(!java.follows_horizon());
    let store = fs::read_to_string(data.join(FILE)).unwrap();
    assert_eq!(
        store.matches("\"minecraft\": \"1.21.4\"").count(),
        2,
        "{store}"
    );
    let mut cmd = Command::new("game");
    let refused = apply(&mut cmd, &java).unwrap_err();
    assert!(
        refused.contains("plays Minecraft 1.21.4 (Java Edition)"),
        "{refused}"
    );
    edit_in(&home, &data, &java.id, |m| {
        m.java.as_mut().unwrap().memory_mb = Some(6144)
    })
    .unwrap();
    let edited = find_in(&list_in(&home, &data), &java.id).unwrap();
    assert_eq!(edited.java.unwrap().memory_mb, Some(6144));
    fs::remove_dir_all(&root).unwrap();
}

/// Delete moves an instance's folder to the Trash and forgets it; one deleted outside the
/// launcher is forgotten when the list is next read (#horizon-bugs: an instance that stayed).
/// Groups order case-insensitively (names already did): case variants of
/// one group sit together instead of ASCII capitals splitting them apart.
#[test]
fn groups_sort_case_insensitively_with_their_names() {
    let root = scratch("group-case");
    let (home, data) = (root.join("home"), root.join("data"));
    player_home(&home);
    for (name, group) in [
        ("one", "Beta"),
        ("two", "alpha"),
        ("three", "Alpha"),
        ("four", "beta"),
    ] {
        create_in(&home, &data, name, None, None).unwrap();
        edit_in(&home, &data, name, |m| m.group = Some(group.into())).unwrap();
    }
    let groups: Vec<String> = list_in(&home, &data)
        .into_iter()
        .filter_map(|i| i.group)
        .collect();
    assert_eq!(groups, ["Alpha", "alpha", "beta", "Beta"]);
    fs::remove_dir_all(&root).unwrap();
}

/// Accented names fold Unicode case for duplicates and lookup, as they do
/// in the lists' ordering: `CAFÉ` cannot be created beside `Café`, finds
/// it, and cannot be renamed onto it.
#[test]
fn accented_names_match_case_insensitively_for_duplicates_and_lookup() {
    let root = scratch("accent-name");
    let (home, data) = (root.join("home"), root.join("data"));
    player_home(&home);
    create_in(&home, &data, "Café", None, None).unwrap();
    assert!(
        create_in(&home, &data, "CAFÉ", None, None).is_err(),
        "the accented duplicate is refused"
    );
    assert_eq!(
        find_in(&list_in(&home, &data), "CAFÉ").unwrap().name,
        "Café"
    );
    create_in(&home, &data, "Other", None, None).unwrap();
    assert!(
        edit_in(&home, &data, "Other", |m| m.name = Some("CAFÉ".into())).is_err(),
        "renaming onto the folded name is refused"
    );
    let mut store = Store::load(&data).unwrap();
    let other = store
        .instances
        .iter()
        .find(|(_, meta)| meta.name.as_deref() == Some("Other"))
        .map(|(id, _)| id.clone())
        .unwrap();
    // A case-only rename of `Café` onto `café`, held by another instance in
    // the store, still validates: the check runs on exact inequality.
    store.instances.entry(other.clone()).or_default().name = Some("café".into());
    store.save(&data).unwrap();
    assert!(
        edit_in(&home, &data, "Café", |m| m.name = Some("café".into())).is_err(),
        "a case-only rename onto an existing folded name is refused"
    );
    // Without the collision the same case-only rename succeeds.
    store.instances.entry(other.clone()).or_default().name = Some("Else".into());
    store.save(&data).unwrap();
    assert!(
        edit_in(&home, &data, "Café", |m| m.name = Some("café".into())).is_ok(),
        "a case-only rename without a collision works"
    );
    // An ASCII case-only rename has the same hazard: the old predicate
    // (`eq_ignore_ascii_case`) treated `Cafe` -> `cafe` as no rename at all
    // and skipped validation, letting it collide with another `cafe`.
    create_in(&home, &data, "Cafe", None, None).unwrap();
    let mut store = Store::load(&data).unwrap();
    store.instances.entry(other).or_default().name = Some("cafe".into());
    store.save(&data).unwrap();
    assert!(
        edit_in(&home, &data, "Cafe", |m| m.name = Some("cafe".into())).is_err(),
        "an ASCII case-only rename onto an existing name is refused"
    );
    let mut store = Store::load(&data).unwrap();
    store
        .instances
        .iter_mut()
        .filter(|(_, meta)| meta.name.as_deref() == Some("cafe"))
        .for_each(|(_, meta)| meta.name = Some("Else".into()));
    store.save(&data).unwrap();
    assert!(
        edit_in(&home, &data, "Cafe", |m| m.name = Some("cafe".into())).is_ok(),
        "an ASCII case-only rename without a collision works"
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn deleted_instances_go_to_the_trash_and_are_forgotten() {
    let root = scratch("delete");
    let (home, data, trash) = (root.join("home"), root.join("data"), root.join("trash"));
    player_home(&home);
    let to_trash = |p: &Path| crate::desktop_seams::to_folder(p, &trash);
    let survival = create_in(&home, &data, "Survival", None, None).unwrap();
    put(&survival.home.join("saves/Base/level.dat"), "base");
    edit_in(&home, &data, "Survival", |m| m.group = Some("Mine".into())).unwrap();
    let (gone, saved) = delete_in(&home, &data, "survival", &to_trash).unwrap();
    saved.unwrap();
    assert_eq!(gone.id, "survival");
    assert_eq!(
        fs::read(trash.join("survival/saves/Base/level.dat")).unwrap(),
        b"base"
    );
    assert!(find_in(&list_in(&home, &data), "Survival").is_err());
    assert!(!Store::load(&data)
        .unwrap()
        .instances
        .contains_key("survival"));
    // An imported pack goes like an instance; the game's home stays on disk.
    assert!(home.join("saves/World/level.dat").is_file());
    delete_in(&home, &data, "port:small-pack", &to_trash)
        .unwrap()
        .1
        .unwrap();
    assert!(trash
        .join("small-pack/home/saves/Modded/level.dat")
        .is_file());
    // A folder removed by hand: its choices are dropped, a new one of that name starts clean.
    create_in(&home, &data, "Skyblock", None, None).unwrap();
    edit_in(&home, &data, "Skyblock", |m| m.group = Some("Old".into())).unwrap();
    fs::remove_dir_all(home.join(OWN).join("skyblock")).unwrap();
    assert!(find_in(&list_in(&home, &data), "Skyblock").is_err());
    assert!(!Store::load(&data)
        .unwrap()
        .instances
        .contains_key("skyblock"));
    let again = create_in(&home, &data, "Skyblock", None, None).unwrap();
    assert_eq!(again.group, None);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn default_instance_can_be_removed_when_others_exist_and_returns_when_last_goes() {
    let root = scratch("delete-default");
    let (home, data, trash) = (root.join("home"), root.join("data"), root.join("trash"));
    put(&home.join("saves/World/level.dat"), "world");
    let to_trash = |p: &Path| crate::desktop_seams::to_folder(p, &trash);

    // Cannot remove the default instance when it is the only one.
    assert!(delete_in(&home, &data, DEFAULT, &to_trash)
        .unwrap_err()
        .contains("only instance"));
    assert!(home.join("saves/World/level.dat").is_file());

    // Once other instances exist, the default instance can be removed without trashing game_home.
    create_in(&home, &data, "Zeta", None, None).unwrap();
    create_in(&home, &data, "Alpha", None, None).unwrap();
    edit_in(&home, &data, DEFAULT, |m| {
        m.name = Some("Main".into());
        m.version = Some("nightly-1".into());
    })
    .unwrap();

    let (gone, saved) = delete_in(&home, &data, DEFAULT, &to_trash).unwrap();
    saved.unwrap();
    assert_eq!(gone.id, DEFAULT);
    assert_eq!(gone.kind, Kind::Default);
    assert!(home.join("saves/World/level.dat").is_file());
    assert!(!trash.exists());

    let store = Store::load(&data).unwrap();
    assert!(store.default_hidden);

    // Remaining instances are sorted from index 0 and no longer include the default.
    let ids: Vec<String> = list_in(&home, &data).into_iter().map(|i| i.id).collect();
    assert_eq!(ids, ["alpha", "zeta"]);

    // Replaying the reserved "horizon" id never falls through to a custom instance named "Horizon".
    let custom = create_in(&home, &data, "Horizon", None, None).unwrap();
    assert_ne!(custom.id, DEFAULT);
    assert!(delete_in(&home, &data, DEFAULT, &to_trash).is_err());
    assert!(find_in(&list_in(&home, &data), &custom.id).is_ok());
    // Nor does it play or select that one; its own name still does.
    assert!(find_in(&list_in(&home, &data), DEFAULT).is_err());
    assert!(find_in(&list_in(&home, &data), "Horizon").is_ok());
    delete_in(&home, &data, &custom.id, &to_trash)
        .unwrap()
        .1
        .unwrap();

    // Deleting one keeps the default hidden while another remains.
    delete_in(&home, &data, "alpha", &to_trash)
        .unwrap()
        .1
        .unwrap();
    let ids: Vec<String> = list_in(&home, &data).into_iter().map(|i| i.id).collect();
    assert_eq!(ids, ["zeta"]);

    // Deleting the last remaining instance brings the default back so the list is never empty.
    delete_in(&home, &data, "zeta", &to_trash)
        .unwrap()
        .1
        .unwrap();
    let store = Store::load(&data).unwrap();
    assert!(!store.default_hidden);
    let back = list_in(&home, &data);
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].id, DEFAULT);
    // Still pinned, so its worlds don't open in a newer version.
    assert_eq!(back[0].name, "Main");
    assert_eq!(back[0].version.as_deref(), Some("nightly-1"));

    // The default also comes back for good when the last other one goes some other way.
    let beta = create_in(&home, &data, "Beta", None, None).unwrap();
    delete_in(&home, &data, DEFAULT, &to_trash)
        .unwrap()
        .1
        .unwrap();
    fs::remove_dir_all(&beta.work).unwrap();
    let ids: Vec<String> = list_in(&home, &data).into_iter().map(|i| i.id).collect();
    assert_eq!(ids, [DEFAULT]);
    assert!(!Store::load(&data).unwrap().default_hidden);

    fs::remove_dir_all(&root).unwrap();
}

/// Two builds installed and an instance beside the default one, whose choices are saved.
fn default_with_choices() {
    for tag in [NOV_21, NOV_22] {
        put(&backend::version_dir(tag).join(backend::COMPLETE), "");
    }
    put(&backend::game_home().join("saves/World/level.dat"), "world");
    create("Other", None).unwrap();
    edit(DEFAULT, |m| {
        m.name = Some("Main".into());
        m.version = Some(NOV_21.into());
        m.launch.wrapper = "gamescope --".into();
    })
    .unwrap();
}

#[test]
fn the_removed_default_comes_back_with_its_version_name_and_launch_options() {
    if ran_in_fresh_home(
        "instances::tests::the_removed_default_comes_back_with_its_version_name_and_launch_options",
        "HORIZON_TEST_RESTORE",
    ) {
        return;
    }
    default_with_choices();
    let settings = backend::Settings {
        instance_versions_migrated: true,
        ..Default::default()
    };
    settings.save().unwrap();
    let before = find(DEFAULT).unwrap();
    assert_eq!(removed_default(), None);
    delete(DEFAULT).unwrap();
    assert_eq!(removed_default().as_deref(), Some("Main"));
    assert_eq!(selected().id, "other");

    // The build its worlds were played in is kept meanwhile.
    let installed = [NOV_22.to_owned(), NOV_21.to_owned()];
    let settings = backend::Settings::load();
    assert!(protected_versions(&installed, &settings)
        .unwrap()
        .contains(&NOV_21.to_owned()));
    assert_eq!(
        version_user(&installed, NOV_21).unwrap().as_deref(),
        Some("Main")
    );

    let back = restore_default().unwrap();
    assert_eq!(back, before);
    assert_eq!(back.launch.wrapper, "gamescope --");
    assert_eq!(removed_default(), None);
    let ids: Vec<String> = list().into_iter().map(|i| i.id).collect();
    assert_eq!(ids, [DEFAULT, "other"]);
    assert_eq!(selected().id, "other");
    // Nothing to do a second time.
    assert_eq!(restore_default().unwrap(), before);

    // A launcher from before this one saves the list without what it doesn't know: the default
    // shows again, still pinned.
    delete(DEFAULT).unwrap();
    let file = backend::data_dir().join(FILE);
    let mut saved: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert!(saved
        .as_object_mut()
        .unwrap()
        .remove("default_hidden")
        .is_some());
    put(&file, &saved.to_string());
    assert_eq!(find(DEFAULT).unwrap(), before);
}

#[test]
fn the_default_is_not_removed_while_its_game_runs() {
    let root = scratch("remove-running-default");
    let (home, data) = (root.join("home"), root.join("data"));
    put(&home.join("saves/World/level.dat"), "world");
    create_in(&home, &data, "Other", None, None).unwrap();
    let trash = |_: &Path| -> Result<(), String> { panic!("nothing is deleted") };
    let running = crate::cache_cleanup::claim_instance_in(&home, &data).unwrap();
    let refused = delete_in(&home, &data, DEFAULT, &trash).unwrap_err();
    assert!(refused.contains("running"), "{refused}");
    assert!(!Store::load(&data).unwrap().default_hidden);
    drop(running);
    delete_in(&home, &data, DEFAULT, &trash).unwrap().1.unwrap();
    assert!(Store::load(&data).unwrap().default_hidden);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_folder_named_horizon_never_shares_the_defaults_choices() {
    let root = scratch("own-horizon");
    let (home, data, trash) = (root.join("home"), root.join("data"), root.join("trash"));
    let to_trash = |p: &Path| crate::desktop_seams::to_folder(p, &trash);
    put(&home.join("saves/World/level.dat"), "world");
    put(
        &home.join(OWN).join(DEFAULT).join("saves/Own/level.dat"),
        "own",
    );
    edit_in(&home, &data, DEFAULT, |m| {
        m.version = Some(NOV_21.into());
        m.launch.wrapper = "gamescope --".into();
    })
    .unwrap();
    delete_in(&home, &data, DEFAULT, &to_trash)
        .unwrap()
        .1
        .unwrap();

    let all = list_in(&home, &data);
    assert_eq!(all.len(), 1);
    assert_eq!((all[0].kind, all[0].version.as_deref()), (Kind::Own, None));
    assert_eq!(all[0].launch, Launch::default());
    assert!(find_in(&all, DEFAULT).is_err());

    // Deleting that one takes its own folder, and none of what the default saved.
    let own = all[0].id.clone();
    delete_in(&home, &data, &own, &to_trash).unwrap().1.unwrap();
    assert!(!home.join(OWN).join(DEFAULT).exists());
    assert!(home.join("saves/World/level.dat").is_file());
    let back = list_in(&home, &data);
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].id, DEFAULT);
    assert_eq!(back[0].version.as_deref(), Some(NOV_21));
    assert_eq!(back[0].launch.wrapper, "gamescope --");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn migration_pins_a_default_removed_before_it_ran() {
    let root = scratch("migrate-removed-default");
    let (game, data) = (root.join("game"), root.join("data"));
    create_in(&game, &data, "Other", None, None).unwrap();
    let trash = |_: &Path| -> Result<(), String> { panic!("nothing is deleted") };
    delete_in(&game, &data, DEFAULT, &trash).unwrap().1.unwrap();
    let installed = [NOV_22.to_owned(), NOV_21.to_owned()];
    let mut settings = backend::Settings {
        selected: Some(NOV_21.into()),
        ..Default::default()
    };
    absorb_held_selection_in(&game, &data, &installed, &mut settings).unwrap();
    assert!(settings.instance_versions_migrated);
    assert!(Store::load(&data).unwrap().default_hidden);
    let back = restore_default_in(&game, &data).unwrap();
    assert_eq!(back.version.as_deref(), Some(NOV_21));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn play_starts_after_a_deletion_was_cut_off() {
    if ran_in_fresh_home(
        "instances::tests::play_starts_after_a_deletion_was_cut_off",
        "HORIZON_TEST_CUT_OFF_DELETE",
    ) {
        return;
    }
    default_with_choices();
    delete(DEFAULT).unwrap();
    assert_eq!(selected().id, "other");
    // A deletion that fails leaves the selection as it was.
    let refuse = |_: &Path| -> Result<(), String> { Err("no trash".into()) };
    assert!(delete_selecting("other", true, &refuse).is_err());
    assert_eq!(selected().id, "other");
    assert_eq!(for_launch(None).unwrap().id, "other");

    // The launcher dies right after the folder went.
    let died = std::panic::catch_unwind(|| {
        delete_selecting("other", true, &|folder| {
            fs::remove_dir_all(folder).unwrap();
            panic!("cut off");
        })
    });
    assert!(died.is_err());
    let next = for_launch(None).unwrap();
    assert_eq!(next.id, DEFAULT);
    assert_eq!(next.version.as_deref(), Some(NOV_21));
}

#[test]
fn the_removed_defaults_name_stays_taken() {
    let root = scratch("removed-name");
    let (home, data) = (root.join("home"), root.join("data"));
    fs::create_dir_all(&home).unwrap();
    create_in(&home, &data, "Other", None, None).unwrap();
    edit_in(&home, &data, DEFAULT, |m| {
        m.name = Some("Survival".into());
        m.version = Some(NOV_21.into());
    })
    .unwrap();
    let trash = |_: &Path| -> Result<(), String> { panic!("nothing is trashed") };
    delete_in(&home, &data, DEFAULT, &trash).unwrap().1.unwrap();
    assert!(create_in(&home, &data, "survival", None, None).is_err());
    assert!(edit_in(&home, &data, "Other", |m| m.name = Some("Survival".into())).is_err());
    create_in(&home, &data, "Survival 2", None, None).unwrap();

    restore_default_in(&home, &data).unwrap();
    let named = edit_in(&home, &data, "Survival", |m| m.version = None).unwrap();
    assert_eq!(named.id, DEFAULT);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_new_instances_id_is_never_the_removed_defaults_name() {
    let root = scratch("removed-id");
    let (home, data) = (root.join("home"), root.join("data"));
    fs::create_dir_all(&home).unwrap();
    create_in(&home, &data, "Other", None, None).unwrap();
    edit_in(&home, &data, DEFAULT, |m| m.name = Some("my-world".into())).unwrap();
    let trash = |_: &Path| -> Result<(), String> { panic!("nothing is trashed") };
    delete_in(&home, &data, DEFAULT, &trash).unwrap().1.unwrap();
    let made = create_in(&home, &data, "My World", None, None).unwrap();
    assert_eq!(made.name, "My World");

    restore_default_in(&home, &data).unwrap();
    let all = list_in(&home, &data);
    assert_eq!(find_in(&all, "my-world").unwrap().id, DEFAULT);
    assert_eq!(find_in(&all, "My World").unwrap().id, made.id);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn deleting_by_id_takes_the_folder_with_exactly_that_id() {
    if ran_in_fresh_home(
        "instances::tests::deleting_by_id_takes_the_folder_with_exactly_that_id",
        "HORIZON_TEST_EXACT_ID",
    ) {
        return;
    }
    let own = backend::game_home().join(OWN);
    for id in ["World", " World"] {
        fs::create_dir_all(own.join(id)).unwrap();
    }
    let trash = |folder: &Path| fs::remove_dir_all(folder).map_err(|e| e.to_string());
    let (gone, ..) = delete_selecting(" World", true, &trash).unwrap();
    assert_eq!(gone.id, " World");
    assert!(own.join("World").is_dir());
    // A second click on a row that is gone deletes nothing else, a same-named one neither.
    edit("World", |m| m.name = Some("Gone".into())).unwrap();
    assert!(delete_selecting(" World", true, &trash).is_err());
    assert!(delete_selecting("Gone", true, &trash).is_err());
    assert!(edit_id("Gone", |m| m.group = Some("Wrong".into())).is_err());
    assert!(own.join("World").is_dir());
}

#[test]
fn a_name_two_instances_answer_to_deletes_neither() {
    if ran_in_fresh_home(
        "instances::tests::a_name_two_instances_answer_to_deletes_neither",
        "HORIZON_TEST_SHARED_NAME",
    ) {
        return;
    }
    let trash = |_: &Path| -> Result<(), String> { panic!("nothing is trashed") };
    // An imported pack can have the name of an instance.
    let mut store = Store::default();
    for (id, name) in [("a", "Same"), ("b", "Same"), ("c", "d"), ("d", "Other")] {
        fs::create_dir_all(backend::game_home().join(OWN).join(id)).unwrap();
        store.instances.entry(id.into()).or_default().name = Some(name.into());
    }
    store.save(&backend::data_dir()).unwrap();
    let refused = delete_selecting("same", false, &trash).unwrap_err();
    assert!(
        refused.contains("(a)") && refused.contains("(b)"),
        "{refused}"
    );
    assert!(edit("same", |m| m.group = Some("Wrong".into())).is_err());
    // One's id is the other's name.
    assert!(delete_selecting("d", false, &trash).is_err());
    let done = delete_selecting("Other", false, &|_| Ok(())).unwrap();
    assert_eq!(done.0.id, "d");
}

#[test]
fn unreadable_settings_stop_a_deletion_and_are_kept() {
    if ran_in_fresh_home(
        "instances::tests::unreadable_settings_stop_a_deletion_and_are_kept",
        "HORIZON_TEST_BAD_SETTINGS",
    ) {
        return;
    }
    default_with_choices();
    let settings = backend::data_dir().join("settings.json");
    let damaged = "{\"game_args\": \"--mine\", ";
    put(&settings, damaged);
    let before = fs::read_to_string(backend::data_dir().join(FILE)).unwrap();
    let trash = |_: &Path| -> Result<(), String> { panic!("nothing is trashed") };
    assert!(delete_selecting(DEFAULT, true, &trash).is_err());
    assert!(delete_selecting("other", true, &trash).is_err());
    assert!(select("other").is_err());
    assert_eq!(fs::read_to_string(&settings).unwrap(), damaged);
    let after = fs::read_to_string(backend::data_dir().join(FILE)).unwrap();
    assert_eq!(after, before);
}

#[test]
fn play_starts_the_default_once_the_last_modpack_is_removed() {
    if ran_in_fresh_home(
        "instances::tests::play_starts_the_default_once_the_last_modpack_is_removed",
        "HORIZON_TEST_LAST_PACK",
    ) {
        return;
    }
    let work = modpacks::ports_dir().join("family");
    let pack = horizon_port_pack::import::Pack {
        name: "Family".into(),
        ..Default::default()
    };
    put(
        &work.join("pack.json"),
        &serde_json::to_string(&pack).unwrap(),
    );
    edit(DEFAULT, |m| m.version = Some(NOV_21.into())).unwrap();
    delete(DEFAULT).unwrap();
    assert_eq!(for_launch(None).unwrap().id, "port:family");

    remove_pack(&work).unwrap();
    let next = for_launch(None).unwrap();
    assert_eq!(next.id, DEFAULT);
    assert_eq!(next.version.as_deref(), Some(NOV_21));
}

/// The folder goes to the Trash before the store save runs: when that save
/// fails, the deletion still stands and the failure rides along separately
/// for the caller to report (the GUI reloads instead of keeping a stale row).
#[test]
fn a_deletion_whose_store_save_fails_still_stands() {
    let root = scratch("delete-save-fails");
    let (home, data, trash) = (root.join("home"), root.join("data"), root.join("trash"));
    player_home(&home);
    create_in(&home, &data, "Survival", None, None).unwrap();
    edit_in(&home, &data, "Survival", |m| m.group = Some("Mine".into())).unwrap();
    let data_file = data.join("instances.json");
    let trash_dir = trash.clone();
    let sabotage = move |p: &Path| {
        let moved = crate::desktop_seams::to_folder(p, &trash_dir);
        let _ = fs::remove_file(&data_file);
        let _ = fs::create_dir(&data_file);
        moved
    };
    let (gone, saved) = delete_in(&home, &data, "survival", &sabotage).unwrap();
    assert_eq!(gone.id, "survival");
    assert!(
        saved.is_err(),
        "the store save failure is reported separately"
    );
    assert!(
        trash.join("survival").is_dir(),
        "the folder is in the Trash"
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn the_mod_browser_installs_for_the_instance_loader() {
    let vanilla = JavaGame {
        minecraft: "1.21.1".into(),
        ..JavaGame::default()
    };
    assert_eq!(vanilla.target().loader, None);
    let quilt = JavaGame {
        loader: Some(crate::loaders::Loader {
            kind: crate::loaders::Kind::Quilt,
            version: "0.30.1".into(),
        }),
        ..vanilla
    };
    let target = quilt.target();
    assert_eq!(
        (target.minecraft.as_str(), target.loader.as_deref()),
        ("1.21.1", Some("quilt"))
    );
    // A Quilt instance takes Fabric mods too.
    assert!(target.accepts("fabric") && !target.accepts("neoforge"));
}

/// A chosen picture is kept scaled to 128 pixels in the instance's folder; removing it moves it
/// to the trash; a file that isn't an image is refused.
#[test]
fn a_picture_is_kept_small_and_goes_to_the_trash() {
    let root = scratch("picture");
    let (home, trash) = (root.join("home"), root.join("trash"));
    let mut photo = Vec::new();
    image::RgbaImage::from_pixel(600, 400, image::Rgba([200, 90, 40, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut photo),
            image::ImageFormat::Png,
        )
        .unwrap();
    let png = picture(photo).unwrap();
    let to_trash = |p: &Path| crate::desktop_seams::to_folder(p, &trash);
    set_picture(&home, Some(&png), &to_trash).unwrap();
    let kept = image::open(home.join(PICTURE)).unwrap();
    assert_eq!((kept.width(), kept.height()), (128, 85));
    set_picture(&home, None, &to_trash).unwrap();
    assert!(!home.join(PICTURE).exists());
    assert!(trash.join(PICTURE).is_file());
    // Nothing to remove is fine.
    set_picture(&home, None, &to_trash).unwrap();
    assert!(picture(b"not an image".to_vec()).is_err());
    fs::remove_dir_all(&root).unwrap();
}

/// Edit switches what an instance plays (Horizon, Vanilla, a loader, another Minecraft version):
/// its folder, with its worlds, mods and options, stays byte for byte as it was, a Java
/// instance's settings come back after a turn as Horizon, and what can't keep working is named
/// first. The game's home plays what it was made with.
#[test]
fn switching_what_an_instance_plays_keeps_its_worlds_mods_and_settings() {
    use crate::loaders::{Kind as L, Loader};
    let root = scratch("switch");
    let (home, data) = (root.join("horizon"), root.join("launcher"));
    player_home(&home);
    let made = create_in(&home, &data, "Mine", None, None).unwrap();
    put(&made.home.join("saves/Base/level.dat"), "base");
    put(&made.home.join("saves/Base/region/r.0.0.mca"), "region");
    put(
        &made
            .home
            .join(crate::browser::java::MODS_DIR)
            .join("minimap.hmod"),
        "content hmod",
    );
    put(
        &made
            .home
            .join(crate::native_mods::INSTALLED)
            .join("treefall.hmod"),
        "native hmod",
    );
    put(
        &made
            .home
            .join(crate::native_mods::INSTALLED)
            .join("obsolete.hnmod"),
        "not a supported package",
    );
    put(&made.home.join("options.txt"), "fov:90");
    edit_in(&home, &data, &made.id, |m| {
        m.version = Some("nightly-2026-11-01-c9d474d".into())
    })
    .unwrap();
    let before = files(&made.home);
    let fabric = |v: &str| Plays::Java {
        minecraft: v.into(),
        loader: Some(Loader {
            kind: L::Fabric,
            version: "0.16.0".into(),
        }),
    };

    // Horizon to Fabric: both kinds of Horizon mod stop loading; its world changes version.
    let now = find_in(&list_in(&home, &data), &made.id).unwrap();
    assert_eq!(
        unkept(&now, &fabric("1.21.1"), "26.3"),
        [
            Unkept::Mods {
                count: 2,
                made_for: "Horizon".into()
            },
            Unkept::Worlds {
                count: 1,
                from: "26.3".into(),
                to: "1.21.1".into()
            },
        ]
    );
    let java = switch::switch_in(&home, &data, &made.id, fabric("1.21.1")).unwrap();
    assert_eq!(java.java.as_ref().unwrap().minecraft, "1.21.1");
    assert_eq!(java.version.as_deref(), Some("nightly-2026-11-01-c9d474d"));
    edit_in(&home, &data, &made.id, |m| {
        m.java.as_mut().unwrap().memory_mb = Some(6144);
        m.java.as_mut().unwrap().jvm_args = "-XX:+UseZGC".into();
    })
    .unwrap();
    put(&made.home.join("mods/sodium.jar"), "jar");
    let with_jar = files(&made.home);

    // Fabric to Quilt keeps Fabric's mods working; another Minecraft version may not.
    let quilt = Plays::Java {
        minecraft: "1.21.1".into(),
        loader: Some(Loader {
            kind: L::Quilt,
            version: "0.27.0".into(),
        }),
    };
    let java = find_in(&list_in(&home, &data), &made.id).unwrap();
    assert_eq!(unkept(&java, &quilt, "26.3"), []);
    assert_eq!(
        unkept(&java, &fabric("1.20.1"), "26.3")[0],
        Unkept::ModsVersion {
            count: 1,
            from: "1.21.1".into(),
            to: "1.20.1".into()
        }
    );

    // A turn as Horizon, then Vanilla: the Java settings come back, nothing on disk moved.
    switch::switch_in(&home, &data, &made.id, Plays::Horizon).unwrap();
    let horizon = find_in(&list_in(&home, &data), &made.id).unwrap();
    assert_eq!(horizon.java, None);
    let vanilla = Plays::Java {
        minecraft: "1.21.4".into(),
        loader: None,
    };
    let back = switch::switch_in(&home, &data, &made.id, vanilla).unwrap();
    let back = back.java.unwrap();
    assert_eq!(
        (
            back.minecraft.as_str(),
            back.memory_mb,
            back.jvm_args.as_str()
        ),
        ("1.21.4", Some(6144), "-XX:+UseZGC")
    );
    assert_eq!(back.loader, None);
    assert_eq!(files(&made.home), with_jar);
    assert_eq!(
        with_jar.len(),
        before.len() + 1,
        "only the jar put there is new"
    );

    // The game's home can't switch, and is left as it was.
    let home_files = files(&home.join("saves"));
    let refused = switch::switch_in(&home, &data, DEFAULT, Plays::Horizon).unwrap_err();
    assert!(refused.contains("plays what it was made with"), "{refused}");
    assert_eq!(files(&home.join("saves")), home_files);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn legacy_selection_preserves_the_build_played_and_latest_follows_nightlies_after_migration() {
    let root = tempfile::tempdir().unwrap();
    let (game, data) = (root.path().join("game"), root.path().join("launcher"));
    fs::create_dir_all(game.join(OWN).join("family")).unwrap();
    put(
        &data.join(FILE),
        r#"{"instances":{"family":{"channel":"stable","group":"g"},"horizon":{"channel":"beta"}}}"#,
    );
    let installed = [NOV_22, "v0.2.97"].map(String::from);
    let legacy = r#"{"selected":"v0.2.97","following":null}"#;
    let migrate = || {
        let mut settings = backend::Settings::parse(legacy);
        absorb_held_selection_in(&game, &data, &installed, &mut settings).unwrap();
        settings
    };
    migrate();
    // Interrupted before writing settings. Another save must keep enough to retry.
    edit_in(&game, &data, "family", |m| m.name = Some("Family".into())).unwrap();
    let migrated = migrate();
    migrate_legacy_channels(&data, &installed, migrated.selected.as_deref()).unwrap();
    let all = list_in(&game, &data);
    assert_eq!(
        find_in(&all, DEFAULT).unwrap().version.as_deref(),
        Some("v0.2.97")
    );
    let family = find_in(&all, "family").unwrap();
    assert_eq!(family.group.as_deref(), Some("g"));
    assert_eq!(family.version, None);
    assert_eq!(
        family.installed_version(&installed, None).as_deref(),
        Some(NOV_22)
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(data.join(FILE)).unwrap()).unwrap();
    assert!(saved["instances"]["family"].get("channel").is_none());
}

#[test]
fn existing_instance_channels_migrate_even_after_global_selection_was_absorbed() {
    if ran_in_fresh_home(
        "instances::tests::existing_instance_channels_migrate_even_after_global_selection_was_absorbed",
        "HORIZON_TEST_INSTANCE_CHANNELS",
    ) {
        return;
    }
    let data = backend::data_dir();
    let settings = data.join("settings.json");
    let store = data.join(FILE);
    let versions = backend::versions_dir();
    let home = backend::game_home();
    for id in ["pinned", "held", "latest"] {
        fs::create_dir_all(home.join(OWN).join(id)).unwrap();
    }
    let world = home.join("saves/Family/level.dat");
    put(&world, "existing world");
    let original = format!(r#"{{"instance_versions_migrated":true,"selected":"{NOV_22}"}}"#);
    put(&settings, &original);
    let choices = serde_json::json!({"instances": {
        "horizon": {"channel":"stable"},
        "pinned": {"channel":"stable", "version":"v0.2.97"},
        "held": {"channel":"stable", "held":{"on":NOV_21}},
        "latest": {"channel":"nightly"}
    }})
    .to_string();
    put(&store, &choices);
    // Nothing may discard the old choice if the installed list cannot be read.
    put(&versions, "not a directory");
    assert!(absorb_held_selection().unwrap_err().contains("versions"));
    assert_eq!(fs::read_to_string(&store).unwrap(), choices);
    fs::remove_file(versions).unwrap();
    for tag in [NOV_21, NOV_22, "v0.2.97", "v0.3.0"] {
        put(&backend::version_dir(tag).join(backend::COMPLETE), "");
    }
    // Cleanup between attempts must not discard the build that still needs a pin.
    assert!(
        protected_versions(&backend::installed(), &backend::Settings::load())
            .unwrap()
            .contains(&"v0.3.0".to_owned())
    );
    absorb_held_selection().unwrap();
    assert_eq!(find(DEFAULT).unwrap().version.as_deref(), Some("v0.3.0"));
    assert_eq!(find("pinned").unwrap().version.as_deref(), Some("v0.2.97"));
    let held = find("held").unwrap();
    assert_eq!(held.version, None);
    assert_eq!(
        held.installed_version(&backend::installed(), None)
            .as_deref(),
        Some(NOV_21)
    );
    assert_eq!(find("latest").unwrap().version, None);
    assert_eq!(fs::read_to_string(&world).unwrap(), "existing world");
    assert_eq!(fs::read_to_string(settings).unwrap(), original);
    // Once the player opts back into Latest, another launch must not repin the release.
    edit(DEFAULT, |m| m.version = None).unwrap();
    absorb_held_selection().unwrap();
    assert_eq!(find(DEFAULT).unwrap().version, None);
}

#[test]
fn legacy_release_becomes_a_pin_when_latest_is_a_nightly() {
    let root = tempfile::tempdir().unwrap();
    let (game, data) = (root.path().join("game"), root.path().join("launcher"));
    put(
        &data.join(FILE),
        r#"{"instances":{"horizon":{"channel":"stable"}}}"#,
    );
    let installed = [NOV_22, "v0.3.0"].map(String::from);
    let mut settings = backend::Settings::parse(&format!(r#"{{"selected":"{NOV_22}"}}"#));
    absorb_held_selection_in(&game, &data, &installed, &mut settings).unwrap();
    assert_eq!(list_in(&game, &data)[0].version.as_deref(), Some("v0.3.0"));
}

/// An instance pinned to a version that is gone keeps its pin: Play refuses rather than open its
/// worlds in the launcher's version. One that follows the launcher, or plays Java, has no pin.
#[test]
fn a_pinned_version_that_is_gone_stays_unresolved() {
    let instance = |version: Option<&str>, java: Option<JavaGame>| Instance {
        id: "own".into(),
        name: "Own".into(),
        kind: Kind::Own,
        work: PathBuf::new(),
        home: PathBuf::new(),
        icon: None,
        group: None,
        version: version.map(String::from),
        held: Default::default(),
        native_profile: crate::native_mods::Profile::Optimized,
        played: Duration::ZERO,
        last_played: None,
        launch: Launch::default(),
        java,
    };
    let installed = ["v-b".to_string()];
    assert_eq!(
        instance(Some("v-a"), None).missing_pin(&installed),
        Some("v-a")
    );
    assert_eq!(instance(Some("v-b"), None).missing_pin(&installed), None);
    assert_eq!(instance(None, None).missing_pin(&installed), None);
    let java = Some(JavaGame::default());
    assert_eq!(instance(Some("v-a"), java).missing_pin(&installed), None);
}

/// A sparse file of `len` bytes: it weighs nothing on disk, and reading it whole would allocate.
fn sparse(path: &Path, len: u64) {
    fs::File::create(path).unwrap().set_len(len).unwrap();
}

#[test]
fn a_file_over_the_cap_is_not_read() {
    let dir = scratch("capped");
    let file = dir.join(PICTURE);
    fs::write(&file, b"abc").unwrap();
    assert_eq!(read_capped(&file, 3).unwrap(), b"abc");
    assert!(read_capped(&file, 2).is_err());
    assert!(read_capped(&dir.join("missing"), 3).is_err());
    // Just over the cap: refused from its size, without a read of the zeros.
    sparse(&file, MAX_PICTURE_FILE + 1);
    assert!(read_capped(&file, MAX_PICTURE_FILE).is_err());
    sparse(&file, MAX_TEXT_FILE + 1);
    assert!(read_text_capped(&file, MAX_TEXT_FILE).is_err());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_server_folder_at_or_inside_an_instance_is_refused_by_name() {
    let root = scratch("server-folder");
    let (game, data) = (root.join("horizon"), root.join("launcher"));
    player_home(&game);
    let alpha = game.join("instances/alpha");
    fs::create_dir_all(&alpha).unwrap();
    let refuse = |path: &Path| refuse_server_path_in(path, &game, &data).unwrap_err();
    // The default instance is the game home itself, and a folder inside it.
    assert!(refuse(&game).contains("Horizon"));
    assert!(refuse(&game.join("saves/World/server")).contains("Horizon"));
    // An own instance, the folder itself and one not made yet inside it.
    assert!(refuse(&alpha).contains("alpha"));
    assert!(refuse(&alpha.join("mine")).contains("alpha"));
    // Pack profiles play from `<work>/home`.
    assert!(refuse(&game.join("ports/small-pack/home")).contains("Small Pack"));
    assert!(refuse(&game.join("horizon-packs/cozy/home")).contains("Cozy"));
    // An instance folder that does not exist yet is still an instance folder.
    assert!(refuse(&game.join("instances/future/mine")).contains("future"));
    // Siblings are not inside: a folder beside the game home, and the launcher's own
    // servers folder beside it, are ordinary server folders.
    for folder in [root.join("horizon-server"), data.join("servers/mine")] {
        assert!(
            refuse_server_path_in(&folder, &game, &data).is_ok(),
            "{folder:?}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn a_server_folder_through_a_link_to_an_instance_is_refused() {
    let root = scratch("server-folder-link");
    let (game, data) = (root.join("horizon"), root.join("launcher"));
    player_home(&game);
    let alpha = game.join("instances/alpha");
    put(&alpha.join("options.txt"), "fov:90\n");
    let before = files(&alpha);
    std::os::unix::fs::symlink(&alpha, root.join("alias")).unwrap();
    std::os::unix::fs::symlink(&game, root.join("game-alias")).unwrap();
    let refuse = |path: &Path| refuse_server_path_in(path, &game, &data).unwrap_err();
    assert!(refuse(&root.join("alias")).contains("alpha"));
    // The leaf does not exist yet: the link in its existing parent gives it away.
    assert!(refuse(&root.join("alias/mine")).contains("alpha"));
    assert!(refuse(&root.join("game-alias/mine")).contains("Horizon"));
    assert_eq!(
        files(&alpha),
        before,
        "nothing was written into the instance"
    );
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn a_missing_segment_before_dotdot_does_not_hide_a_link_to_an_instance() {
    let root = scratch("server-folder-dotdot-link");
    let (game, data) = (root.join("horizon"), root.join("launcher"));
    player_home(&game);
    let alpha = game.join("instances/alpha");
    put(&alpha.join("options.txt"), "fov:90\n");
    let before = files(&alpha);
    let safe = root.join("safe");
    fs::create_dir_all(&safe).unwrap();
    std::os::unix::fs::symlink(&alpha, safe.join("alias")).unwrap();
    // `missing` does not exist, so resolving stops at `safe`; folding `..` lexically would
    // land on the link without following it, and creating `missing` later would reach the
    // instance through it. The resolved path must follow the link and be refused.
    let via = safe.join("missing/../alias");
    let refused = refuse_server_path_in(&via, &game, &data).unwrap_err();
    assert!(refused.contains("alpha"), "{refused}");
    assert_eq!(resolved_path(&via), resolved_path(&alpha));
    assert_eq!(
        files(&alpha),
        before,
        "nothing was written into the instance"
    );
    assert!(!safe.join("missing").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_server_program_or_resources_inside_an_instance_is_refused() {
    let root = scratch("server-paths");
    let (game, data) = (root.join("horizon"), root.join("launcher"));
    player_home(&game);
    let alpha = game.join("instances/alpha");
    fs::create_dir_all(&alpha).unwrap();
    let folder = root.join("servers/mine");
    let program = alpha.join("versions/nightly/horizon-client");
    let refused = refuse_server_paths_in(&[&folder, &program], &game, &data).unwrap_err();
    assert!(refused.contains("alpha"), "{refused}");
    let resources = game.join("horizon-packs/cozy/home/resources");
    let refused = refuse_server_paths_in(&[&folder, &resources], &game, &data).unwrap_err();
    assert!(refused.contains("Cozy"), "{refused}");
    assert!(refuse_server_paths_in(&[&folder], &game, &data).is_ok());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn component_prefix_matching_is_componentwise_and_folds_case_only_on_windows() {
    assert!(is_within(Path::new("/a/b/c"), Path::new("/a/b")));
    assert!(is_within(Path::new("/a/b"), Path::new("/a/b")));
    assert!(!is_within(Path::new("/a/bc"), Path::new("/a/b")));
    assert!(!is_within(Path::new("/a"), Path::new("/a/b")));
    #[cfg(windows)]
    {
        assert!(is_within(Path::new(r"C:\A\B\c"), Path::new(r"C:\a\b")));
        assert_eq!(
            structural_instance(Path::new("INSTANCES/Future/mine")).as_deref(),
            Some("Future")
        );
        assert_eq!(
            structural_instance(Path::new("Ports/Pack/HOME")).as_deref(),
            Some("Pack")
        );
    }
    #[cfg(not(windows))]
    {
        assert!(!is_within(Path::new("/A/B/c"), Path::new("/a/b")));
        assert_eq!(
            structural_instance(Path::new("INSTANCES/Future/mine")),
            None
        );
    }
}

/// Only JSON whitespace may precede the store object: a form feed is not
/// JSON whitespace, so a store starting with one stays refused.
#[test]
fn a_store_starting_with_a_form_feed_is_refused() {
    let root = scratch("form-feed-store");
    let data = root.join("data");
    put(&data.join(FILE), "\x0c{\"instances\":{}}");
    assert!(Store::load(&data)
        .unwrap_err()
        .contains("expected a JSON object"));
    put(&data.join(FILE), " \t\r\n{\"instances\":{}}");
    assert!(Store::load(&data).unwrap().instances.is_empty());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn copied_registry_packs_and_a_manual_port_keep_their_pins() {
    let root = scratch("shared-pack-ids");
    player_home(&root);
    let packs = root.join("horizon-packs");
    fs::create_dir_all(packs.join("cozy-copy")).unwrap();
    fs::copy(
        packs.join("cozy/pack.json"),
        packs.join("cozy-copy/pack.json"),
    )
    .unwrap();
    let mut store = Store::default();
    for id in ["port:small-pack", "pack:cozy"] {
        store.instances.insert(
            id.into(),
            Meta {
                group: Some("Mine".into()),
                version: Some("v0.1.0".into()),
                ..Default::default()
            },
        );
    }
    // Supply the manual folder directly: Windows forbids ':' in file names.
    let all = list_with_store(&root, vec!["port:small-pack".into()], &mut store, true);
    for id in ["port:small-pack", "pack:cozy"] {
        let shared: Vec<_> = all.iter().filter(|i| i.id == id).collect();
        assert_eq!(shared.len(), 2);
        for instance in shared {
            assert_eq!(instance.group.as_deref(), Some("Mine"));
            assert_eq!(instance.version.as_deref(), Some("v0.1.0"));
        }
    }
    assert!(store.instances.is_empty());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn duplicating_a_busy_instance_refuses_without_waiting_for_its_mods() {
    let root = tempfile::tempdir().unwrap();
    let (home, data) = (root.path().join("home"), root.path().join("data"));
    let source = create_in(&home, &data, "Source", None, None).unwrap();
    let duplicate = || create_in(&home, &data, "Copy", Some(&source), None);
    std::thread::scope(|scope| {
        let guard = crate::browser::lock_home(&source.home).unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        scope.spawn(move || {
            let _ = send.send(duplicate());
        });
        let result = receive.recv_timeout(Duration::from_secs(5));
        drop(guard);
        assert!(result.unwrap().is_err());
    });
    assert!(!list_in(&home, &data).iter().any(|i| i.name == "Copy"));
    assert_eq!(duplicate().unwrap().name, "Copy");
}
