use super::*;
use horizon_server_launch::config;

#[test]
fn names_sort_by_time() {
    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_792_000_000);
    assert_eq!(
        file_name(t, Some("before-update")).unwrap(),
        "2026-10-14_17-46-40-before-update.zip"
    );
    assert!(file_name(t, Some("../x")).is_err());
    assert_eq!(auto_name(t), "2026-10-14_17-46-40-auto.zip");
}

#[cfg(unix)]
#[test]
fn a_backup_skips_links_and_special_files() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-backup-links-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let outside = dir.join("outside.txt");
    std::fs::write(&outside, b"secret").unwrap();
    let world = dir.join("world");
    std::fs::create_dir(&world).unwrap();
    std::fs::write(world.join("level.dat"), b"level").unwrap();
    std::os::unix::fs::symlink(&outside, world.join("link.txt")).unwrap();
    std::os::unix::fs::symlink(&dir, world.join("link-dir")).unwrap();
    let fifo = CString::new(world.join("pipe").as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let path = create(&dir, &Config::default(), "x.zip").unwrap();
    let zip = ZipArchive::new(File::open(&path).unwrap()).unwrap();
    let mut names: Vec<_> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["world/level.dat"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_backup_collision_preserves_finished_and_partial_files() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-backup-collision-{}",
        std::process::id()
    ));
    std::fs::create_dir(&dir).unwrap();
    let config = Config::default();
    let world = dir.join("world");
    std::fs::create_dir(&world).unwrap();
    std::fs::write(world.join("level.dat"), b"before").unwrap();
    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let name = file_name(t, Some("collision")).unwrap();
    let path = create(&dir, &config, &name).unwrap();
    let original = std::fs::read(&path).unwrap();

    std::fs::write(world.join("level.dat"), b"after").unwrap();
    assert!(create(&dir, &config, &name).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert!(!dir.join(DIR).join(format!("{name}.part")).exists());
    let mut zip = ZipArchive::new(File::open(&path).unwrap()).unwrap();
    let mut restored = Vec::new();
    std::io::Read::read_to_end(&mut zip.by_name("world/level.dat").unwrap(), &mut restored)
        .unwrap();
    assert_eq!(restored, b"before");
    drop(zip);

    let pending = file_name(t, Some("pending")).unwrap();
    let part = dir.join(DIR).join(format!("{pending}.part"));
    std::fs::write(&part, b"another backup in progress").unwrap();
    assert!(create(&dir, &config, &pending).is_err());
    assert_eq!(std::fs::read(&part).unwrap(), b"another backup in progress");
    assert!(!dir.join(DIR).join(&pending).exists());
    assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), b"after");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn backup_output_cannot_alias_the_world() {
    let root = std::env::temp_dir().join(format!(
        "horizon-server-backup-alias-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let config = Config::default();
    let name = "2026-11-13_00-00-00-layout.zip";
    let mut accepted_overlaps = Vec::new();
    for (label, world_target, backup_target, succeeds) in [
        ("world-is-backups", Some("backups"), None, false),
        ("backups-in-world", None, Some("world/archives"), false),
        ("same-target", Some("store"), Some("store"), false),
        ("world-disjoint", Some("world-data"), None, true),
        ("backups-disjoint", None, Some("archive-data"), true),
        (
            "both-disjoint",
            Some("store/world"),
            Some("store/world-archives"),
            true,
        ),
    ] {
        let dir = root.join(label);
        std::fs::create_dir(&dir).unwrap();
        let world = dir.join("world");
        if let Some(target) = world_target {
            std::fs::create_dir_all(dir.join(target)).unwrap();
            std::os::unix::fs::symlink(target, &world).unwrap();
        } else {
            std::fs::create_dir(&world).unwrap();
        }
        let backups = dir.join(DIR);
        if let Some(target) = backup_target {
            std::fs::create_dir_all(dir.join(target)).unwrap();
            std::os::unix::fs::symlink(target, &backups).unwrap();
        }
        std::fs::create_dir(world.join("region")).unwrap();
        std::fs::write(world.join("level.dat"), b"synthetic world").unwrap();
        std::fs::write(world.join("region/r.0.0.mca"), b"synthetic region").unwrap();
        std::fs::write(dir.join("server.toml"), b"synthetic settings").unwrap();

        match create(&dir, &config, name) {
            Ok(path) if succeeds => {
                let mut zip = ZipArchive::new(File::open(path).unwrap()).unwrap();
                let mut entries: Vec<_> = zip
                    .file_names()
                    .map(|name| name.unwrap().into_owned())
                    .collect();
                entries.sort();
                assert_eq!(
                    entries,
                    ["server.toml", "world/level.dat", "world/region/r.0.0.mca"],
                    "{label}"
                );
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(
                    &mut zip.by_name("world/level.dat").unwrap(),
                    &mut bytes,
                )
                .unwrap();
                assert_eq!(bytes, b"synthetic world", "{label}");
            }
            Ok(_) => accepted_overlaps.push(label),
            Err(error) => {
                assert!(!succeeds, "{label}: {error}");
                assert!(!backups.join(name).exists(), "{label}");
            }
        }
        assert!(!backups.join(format!("{name}.part")).exists(), "{label}");
        assert_eq!(
            std::fs::read(world.join("level.dat")).unwrap(),
            b"synthetic world",
            "{label}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::remove_dir_all(&root).unwrap();
    assert!(
        accepted_overlaps.is_empty(),
        "backup accepted overlapping paths: {accepted_overlaps:?}"
    );
}

#[test]
fn only_a_flushed_live_anvil_backup_can_run_under_the_game_lock() {
    let dir = std::env::temp_dir().join(format!("horizon-backup-lock-{}", std::process::id()));
    let world = dir.join("world");
    let config = Config::default();
    let session = SessionLock::acquire(&world).unwrap();
    std::fs::write(world.join("level.dat"), b"anvil").unwrap();
    let error = create(&dir, &config, "offline.zip").unwrap_err();
    assert!(error.contains("already open"), "{error}");
    create_live_anvil(&dir, &config, "live.zip").unwrap();
    assert!(SessionLock::is_locked(&world));
    std::fs::write(world.join(world_storage::NATIVE_LEVEL), b"native").unwrap();
    assert!(create_live_anvil(&dir, &config, "live-native.zip").is_err());
    drop(session);
    create(&dir, &config, "offline.zip").unwrap();
    assert!(!SessionLock::is_locked(&world));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn back_up_and_restore() {
    let dir = std::env::temp_dir().join(format!("horizon-server-backup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let config = Config::default();
    let world = dir.join("world");
    std::fs::create_dir_all(world.join("region")).unwrap();
    std::fs::write(world.join("level.dat"), b"before").unwrap();
    std::fs::write(world.join("region/r.0.0.mca"), vec![7u8; 10_000]).unwrap();
    std::fs::write(world.join("session.lock"), b"x").unwrap();
    std::fs::write(dir.join("server.toml"), config::TEMPLATE).unwrap();
    let t = SystemTime::now();
    let name = file_name(t, None).unwrap();
    create(&dir, &config, &name).unwrap();
    assert_eq!(list(&dir).len(), 1);
    let mut archive = ZipArchive::new(File::open(dir.join(DIR).join(&name)).unwrap()).unwrap();
    assert!(archive.by_name("world/session.lock").is_err());
    // The world changes, then the backup comes back.
    std::fs::write(world.join("level.dat"), b"after").unwrap();
    let moved = restore(&dir, &config, &find(&dir, &name[..10]).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), b"before");
    assert_eq!(
        std::fs::read(world.join("region/r.0.0.mca")).unwrap().len(),
        10_000
    );
    assert!(world.join("session.lock").exists());
    assert!(!SessionLock::is_locked(&world));
    assert!(!moved.join("session.lock").exists());
    assert_eq!(std::fs::read(moved.join("level.dat")).unwrap(), b"after");
    // Only automatic backups are pruned.
    for i in 0..3 {
        let later = t + std::time::Duration::from_secs(10 + i);
        create(&dir, &config, &auto_name(later)).unwrap();
    }
    assert_eq!(prune(&dir, 1).len(), 2);
    let left: Vec<String> = list(&dir).into_iter().map(|b| b.name).collect();
    assert_eq!(left.len(), 2);
    assert!(left.iter().any(|n| n.ends_with("-manual.zip")));
    // A backup is found by its name, or the newest with a label.
    assert_eq!(find(&dir, "manual").unwrap(), name);
    assert_eq!(find(&dir, &left[0]).unwrap(), left[0]);
    assert_eq!(
        find(&dir, left[0].trim_end_matches(".zip")).unwrap(),
        left[0]
    );
    assert_eq!(find(&dir, "auto").unwrap(), left[0]);
    assert!(find(&dir, "nothing").is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_same_second_restore_is_refused_and_leaves_the_world_and_scratch_alone() {
    let dir = std::env::temp_dir().join(format!("horizon-server-clash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let config = Config::default();
    let world = dir.join("world");
    std::fs::create_dir_all(world.join("region")).unwrap();
    std::fs::write(world.join("level.dat"), b"kept").unwrap();
    let name = file_name(SystemTime::now(), None).unwrap();
    create(&dir, &config, &name).unwrap();
    let backup = find(&dir, &name[..10]).unwrap();
    // A restore in the same second already moved a world aside.
    let now = SystemTime::now();
    let taken = dir
        .join(DIR)
        .join(format!("replaced-{}", stamp(now)))
        .join("world");
    std::fs::create_dir_all(&taken).unwrap();
    let error = restore_at(&dir, &config, &backup, now).unwrap_err();
    assert!(error.contains("exists already"), "{error}");
    assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), b"kept");
    assert!(
        !dir.join(".horizon/restore").exists(),
        "the scratch is cleaned"
    );
    // Another second later it goes through.
    let moved = restore_at(
        &dir,
        &config,
        &backup,
        now + std::time::Duration::from_secs(1),
    )
    .unwrap()
    .unwrap();
    assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), b"kept");
    assert_eq!(std::fs::read(moved.join("level.dat")).unwrap(), b"kept");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn restore_one_dimension_only() {
    let dir = std::env::temp_dir().join(format!("horizon-server-dim-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let config = Config::default();
    let world = dir.join("world");
    let overworld = world.join("dimensions/minecraft/overworld/region/r.0.0.mca");
    let nether = world.join("dimensions/minecraft/the_nether/region/r.0.0.mca");
    for (file, bytes) in [(&overworld, "ow-before"), (&nether, "nether-before")] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    }
    std::fs::write(world.join("level.dat"), b"level-before").unwrap();
    let name = file_name(SystemTime::now(), None).unwrap();
    create(&dir, &config, &name).unwrap();
    std::fs::write(&overworld, "ow-after").unwrap();
    std::fs::write(&nether, "nether-after").unwrap();
    std::fs::write(world.join("level.dat"), b"level-after").unwrap();

    // Unknown or malformed dimensions change nothing.
    assert!(restore_dimension(&dir, &config, &name, "minecraft:the_end").is_err());
    assert!(restore_dimension(&dir, &config, &name, "../world").is_err());
    assert!(restore_dimension(&dir, &config, &name, "minecraft:../x").is_err());
    assert_eq!(std::fs::read(&nether).unwrap(), b"nether-after");

    // `the_nether` means `minecraft:the_nether`.
    let moved = restore_dimension(&dir, &config, &name, "the_nether")
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read(&nether).unwrap(), b"nether-before");
    assert_eq!(std::fs::read(&overworld).unwrap(), b"ow-after");
    assert_eq!(
        std::fs::read(world.join("level.dat")).unwrap(),
        b"level-after"
    );
    assert_eq!(
        std::fs::read(moved.join("region/r.0.0.mca")).unwrap(),
        b"nether-after"
    );
    assert!(!dir.join(".horizon/restore").exists());

    // A dimension the world lost comes back too, with nothing to put aside.
    std::fs::remove_dir_all(world.join("dimensions/minecraft/the_nether")).unwrap();
    assert!(
        restore_dimension(&dir, &config, &name, "minecraft:the_nether")
            .unwrap()
            .is_none()
    );
    assert_eq!(std::fs::read(&nether).unwrap(), b"nether-before");
    std::fs::remove_dir_all(&dir).unwrap();
}
#[test]
fn prune_keeps_backups_labelled_by_hand_whatever_their_label() {
    let dir = std::env::temp_dir().join(format!("horizon-server-prune-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(DIR)).unwrap();
    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let names = [
        auto_name(t),
        auto_name(t + std::time::Duration::from_secs(60)),
        file_name(t, Some("nightly-auto")).unwrap(),
    ];
    for name in &names {
        std::fs::write(dir.join(DIR).join(name), b"zip").unwrap();
    }
    assert_eq!(prune(&dir, 0).len(), 2);
    assert!(dir.join(DIR).join(&names[2]).exists(), "kept: made by hand");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_backup_is_readable_by_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("horizon-server-mode-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("world")).unwrap();
    std::fs::write(dir.join("world/level.dat"), b"x").unwrap();
    std::fs::write(dir.join("server.toml"), crate::config::TEMPLATE).unwrap();
    let path = create(&dir, &Config::default(), "b.zip").unwrap();
    let mode = std::fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}

/// `restore NAME` takes "the name given to `backup` (the newest with it)": the whole label after the
/// time stamp, not any name that happens to end the same way.
#[test]
fn a_label_matches_only_the_whole_label() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-backup-label-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(DIR)).unwrap();
    let test = "2026-11-01_00-00-00-test.zip";
    let my_test = "2026-11-02_00-00-00-my-test.zip";
    let update = "2026-11-03_00-00-00-before-update.zip";
    let nightly = "2026-11-04_00-00-00-nightly-auto.zip";
    for name in [test, my_test, update, nightly] {
        std::fs::write(dir.join(DIR).join(name), b"x").unwrap();
    }
    // The label `test` is the older file, not the newer one whose label ends with it.
    assert_eq!(find(&dir, "test").unwrap(), test);
    assert_eq!(find(&dir, "my-test").unwrap(), my_test);
    assert_eq!(find(&dir, "before-update").unwrap(), update);
    assert_eq!(find(&dir, "nightly-auto").unwrap(), nightly);
    // A label that only ends another one names no backup.
    assert!(find(&dir, "update").is_err());
    assert!(find(&dir, "auto").is_err());
    // The other ways in are as before: the file name, and a unique start of it.
    assert_eq!(find(&dir, my_test).unwrap(), my_test);
    assert_eq!(find(&dir, "2026-11-03").unwrap(), update);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `auto` is the automatic backups' name: a backup made by hand under it would have exactly an
/// automatic one's file name, and `prune` would delete it with them.
#[test]
fn a_hand_backup_cannot_take_the_automatic_name() {
    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    assert!(file_name(t, Some("auto")).is_err());
    // The automatic name is still made, and a label that only contains `auto` is still a hand one.
    assert_eq!(auto_name(t), "2023-11-14_22-13-20-auto.zip");
    assert_eq!(
        file_name(t, Some("nightly-auto")).unwrap(),
        "2023-11-14_22-13-20-nightly-auto.zip"
    );
    // So `prune` can only meet automatic backups under that name.
    let dir = std::env::temp_dir().join(format!("horizon-server-hand-auto-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(DIR)).unwrap();
    let later = t + std::time::Duration::from_secs(60);
    let mut names = vec![auto_name(later)];
    names.extend(file_name(t, Some("auto")));
    for name in &names {
        std::fs::write(dir.join(DIR).join(name), b"zip").unwrap();
    }
    assert_eq!(prune(&dir, 0), vec![auto_name(later)]);
    let _ = std::fs::remove_dir_all(&dir);
}

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(BufWriter::new(file));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, bytes) in entries {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn level_dat_nbt(version: i32, series: &str) -> Vec<u8> {
    use horizon_platform::world::{compression::Compression, nbt};
    let root = nbt::NamedTag {
        name: Default::default(),
        tag: nbt::Tag::compound([(
            "Data",
            nbt::Tag::compound([
                ("version", nbt::Tag::Int(version)),
                (
                    "Version",
                    nbt::Tag::compound([("Series", nbt::Tag::String(series.into()))]),
                ),
            ]),
        )]),
    };
    let raw = nbt::write_named(&root, nbt::Limits::saved()).unwrap();
    Compression::Gzip.encode(&raw).unwrap()
}

fn native_guard_bytes() -> Vec<u8> {
    level_dat_nbt(NATIVE_GUARD_VERSION, NATIVE_GUARD_SERIES)
}

fn anvil_level_bytes() -> Vec<u8> {
    level_dat_nbt(19133, "main")
}

#[test]
fn back_up_and_restore_native_world_and_switch_formats() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-backup-native-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let config = Config::default();
    let world = dir.join("world");
    let native_store = world.join("dimensions/minecraft/overworld/chunks.horizon");
    std::fs::create_dir_all(&native_store).unwrap();
    let guard = native_guard_bytes();
    // A valid native world carries both level.horizon.dat and the level.dat guard.
    std::fs::write(world.join("level.dat"), &guard).unwrap();
    std::fs::write(world.join(world_storage::NATIVE_LEVEL), b"native-before").unwrap();
    std::fs::write(native_store.join("commit.sec"), b"commit-v1").unwrap();
    std::fs::write(native_store.join("r.0.0.sr"), b"region-v1").unwrap();

    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_792_000_000);
    let native_zip = file_name(t, Some("native")).unwrap();
    create(&dir, &config, &native_zip).unwrap();

    // Modify the native world, then restore it cleanly (preserving both files).
    std::fs::write(world.join(world_storage::NATIVE_LEVEL), b"native-after").unwrap();
    std::fs::write(native_store.join("r.0.0.sr"), b"region-v2").unwrap();
    let moved = restore_at(&dir, &config, &native_zip, t).unwrap().unwrap();
    assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), guard);
    assert_eq!(
        std::fs::read(world.join(world_storage::NATIVE_LEVEL)).unwrap(),
        b"native-before"
    );
    assert_eq!(
        std::fs::read(native_store.join("r.0.0.sr")).unwrap(),
        b"region-v1"
    );
    assert_eq!(
        std::fs::read(moved.join(world_storage::NATIVE_LEVEL)).unwrap(),
        b"native-after"
    );

    // Full-world restore can also replace an Anvil world with a native backup.
    std::fs::remove_dir_all(&world).unwrap();
    std::fs::create_dir_all(world.join("region")).unwrap();
    let anvil_dat = anvil_level_bytes();
    std::fs::write(world.join("level.dat"), &anvil_dat).unwrap();
    let moved2 = restore_at(
        &dir,
        &config,
        &native_zip,
        t + std::time::Duration::from_secs(1),
    )
    .unwrap()
    .unwrap();
    assert!(world_storage::is_native(&world));
    assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), guard);
    assert_eq!(std::fs::read(moved2.join("level.dat")).unwrap(), anvil_dat);

    // A native backup missing its required level.dat guard is refused (the game cannot open it).
    let native_only_zip = file_name(t, Some("native-only")).unwrap();
    write_zip(
        &dir.join(DIR).join(&native_only_zip),
        &[(
            &format!("world/{}", world_storage::NATIVE_LEVEL),
            b"native-minimal",
        )],
    );
    let err = restore_at(
        &dir,
        &config,
        &native_only_zip,
        t + std::time::Duration::from_secs(2),
    )
    .unwrap_err();
    assert!(err.contains("guard"), "{err}");

    // A native backup with an unclassified (non-guard) level.dat or level.dat_old is refused.
    let opaque_zip = file_name(t, Some("native-opaque")).unwrap();
    write_zip(
        &dir.join(DIR).join(&opaque_zip),
        &[
            ("world/level.dat", b"not-gzip-nbt"),
            (&format!("world/{}", world_storage::NATIVE_LEVEL), b"native"),
        ],
    );
    let err = restore_at(
        &dir,
        &config,
        &opaque_zip,
        t + std::time::Duration::from_secs(3),
    )
    .unwrap_err();
    assert!(err.contains("ambiguous chunk format"), "{err}");
    let old_dat_zip = file_name(t, Some("native-old-dat")).unwrap();
    write_zip(
        &dir.join(DIR).join(&old_dat_zip),
        &[
            ("world/level.dat", &guard),
            ("world/level.dat_old", &guard),
            (&format!("world/{}", world_storage::NATIVE_LEVEL), b"native"),
        ],
    );
    let err = restore_at(
        &dir,
        &config,
        &old_dat_zip,
        t + std::time::Duration::from_secs(4),
    )
    .unwrap_err();
    assert!(err.contains("level.dat_old"), "{err}");

    // Restoring into a missing world directory cleans up on failure and succeeds cleanly.
    std::fs::remove_dir_all(&world).unwrap();
    let err = restore_at(
        &dir,
        &config,
        &old_dat_zip,
        t + std::time::Duration::from_secs(5),
    )
    .unwrap_err();
    assert!(err.contains("level.dat_old"), "{err}");
    assert!(!world.exists());
    assert!(
        restore_at(
            &dir,
            &config,
            &native_zip,
            t + std::time::Duration::from_secs(6),
        )
        .unwrap()
        .is_none()
    );
    assert!(world_storage::is_native(&world));
    assert!(world.join("session.lock").exists());
    assert!(!SessionLock::is_locked(&world));
    assert!(!dir.join(".horizon/restore").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn restore_dimension_supports_native_and_rejects_mismatched_or_corrupt_backups() {
    let dir =
        std::env::temp_dir().join(format!("horizon-server-dim-native-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let config = Config::default();
    let world = dir.join("world");
    let ow = world.join("dimensions/minecraft/overworld/chunks.horizon/r.0.0.sr");
    let nether = world.join("dimensions/minecraft/the_nether/chunks.horizon/r.0.0.sr");
    for (file, bytes) in [(&ow, "ow-before"), (&nether, "nether-before")] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    }
    let guard = native_guard_bytes();
    std::fs::write(world.join("level.dat"), &guard).unwrap();
    std::fs::write(world.join(world_storage::NATIVE_LEVEL), b"native-level").unwrap();

    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_792_000_100);
    let native_zip = file_name(t, Some("native-dim")).unwrap();
    create(&dir, &config, &native_zip).unwrap();

    std::fs::write(&ow, "ow-after").unwrap();
    std::fs::write(&nether, "nether-after").unwrap();
    let moved = restore_dimension(&dir, &config, &native_zip, "the_nether")
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read(&nether).unwrap(), b"nether-before");
    assert_eq!(std::fs::read(&ow).unwrap(), b"ow-after");
    assert_eq!(
        std::fs::read(moved.join("chunks.horizon/r.0.0.sr")).unwrap(),
        b"nether-after"
    );

    // Anvil backup cannot restore one dimension into a native world.
    let anvil_dat = anvil_level_bytes();
    let anvil_zip = file_name(t, Some("anvil-only")).unwrap();
    write_zip(
        &dir.join(DIR).join(&anvil_zip),
        &[
            ("world/level.dat", &anvil_dat),
            (
                "world/dimensions/minecraft/the_nether/region/r.0.0.mca",
                b"mca",
            ),
        ],
    );
    let err = restore_dimension(&dir, &config, &anvil_zip, "the_nether").unwrap_err();
    assert!(err.contains("across chunk formats"), "{err}");

    // Ambiguous backup (real Anvil level.dat + level.horizon.dat) is refused for both restores.
    let mixed_zip = file_name(t, Some("mixed")).unwrap();
    write_zip(
        &dir.join(DIR).join(&mixed_zip),
        &[
            ("world/level.dat", &anvil_dat),
            (&format!("world/{}", world_storage::NATIVE_LEVEL), b"native"),
            (
                "world/dimensions/minecraft/the_nether/chunks.horizon/r.0.0.sr",
                b"sr",
            ),
        ],
    );
    let err = restore_at(&dir, &config, &mixed_zip, t).unwrap_err();
    assert!(err.contains("ambiguous chunk format"), "{err}");
    let err = restore_dimension(&dir, &config, &mixed_zip, "the_nether").unwrap_err();
    assert!(err.contains("ambiguous chunk format"), "{err}");

    // Orphan native level.dat guard without level.horizon.dat is refused for both restores.
    let orphan_guard_zip = file_name(t, Some("orphan-guard")).unwrap();
    write_zip(
        &dir.join(DIR).join(&orphan_guard_zip),
        &[
            ("world/level.dat", &guard),
            (
                "world/dimensions/minecraft/the_nether/chunks.horizon/r.0.0.sr",
                b"sr",
            ),
        ],
    );
    let err = restore_at(&dir, &config, &orphan_guard_zip, t).unwrap_err();
    assert!(err.contains("without"), "{err}");
    let err = restore_dimension(&dir, &config, &orphan_guard_zip, "the_nether").unwrap_err();
    assert!(err.contains("without"), "{err}");

    // Backup holding a conversion journal is refused for both restores (including noncanonical paths).
    let journal_zip = file_name(t, Some("journal")).unwrap();
    write_zip(
        &dir.join(DIR).join(&journal_zip),
        &[
            ("./world/level.dat", &guard),
            (
                &format!("./world/{}", world_storage::NATIVE_LEVEL),
                b"native",
            ),
            (
                &format!("world/./{}", world_storage::CONVERT_JOURNAL),
                b"native\n",
            ),
            (
                "world/dimensions/minecraft/the_nether/chunks.horizon/r.0.0.sr",
                b"sr",
            ),
        ],
    );
    let err = restore_at(&dir, &config, &journal_zip, t).unwrap_err();
    assert!(err.contains("conversion journal"), "{err}");
    let err = restore_dimension(&dir, &config, &journal_zip, "the_nether").unwrap_err();
    assert!(err.contains("conversion journal"), "{err}");

    // Noncanonical native marker (`./world/level.horizon.dat`) alongside Anvil level.dat is caught.
    let noncanon_zip = file_name(t, Some("noncanon")).unwrap();
    write_zip(
        &dir.join(DIR).join(&noncanon_zip),
        &[
            ("world/level.dat", &anvil_dat),
            (
                &format!("./world/{}", world_storage::NATIVE_LEVEL),
                b"native",
            ),
            (
                "world/dimensions/minecraft/the_nether/chunks.horizon/r.0.0.sr",
                b"sr",
            ),
        ],
    );
    let err = restore_dimension(&dir, &config, &noncanon_zip, "the_nether").unwrap_err();
    assert!(err.contains("ambiguous chunk format"), "{err}");

    // Non-regular ZIP Unix file type (FIFO) on a marker entry is rejected.
    let fifo_zip = file_name(t, Some("fifo-marker")).unwrap();
    let fifo_path = dir.join(DIR).join(&fifo_zip);
    {
        let file = File::create(&fifo_path).unwrap();
        let mut zip = ZipWriter::new(BufWriter::new(file));
        let reg = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let fifo = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .system(zip::System::Unix)
            .external_attributes(0o010644 << 16);
        zip.start_file("world/level.dat", reg).unwrap();
        zip.write_all(&guard).unwrap();
        zip.start_file(format!("world/{}", world_storage::NATIVE_LEVEL), fifo)
            .unwrap();
        zip.write_all(b"native").unwrap();
        zip.start_file(
            "world/dimensions/minecraft/the_nether/chunks.horizon/r.0.0.sr",
            reg,
        )
        .unwrap();
        zip.write_all(b"sr").unwrap();
        zip.finish().unwrap();
    }
    {
        let mut check = ZipArchive::new(File::open(&fifo_path).unwrap()).unwrap();
        let entry = check
            .by_name(&format!("world/{}", world_storage::NATIVE_LEVEL))
            .unwrap();
        assert_eq!(entry.unix_mode(), Some(0o010644));
    }
    let err = restore_at(&dir, &config, &fifo_zip, t).unwrap_err();
    assert!(err.contains("not a regular file"), "{err}");
    let err = restore_dimension(&dir, &config, &fifo_zip, "the_nether").unwrap_err();
    assert!(err.contains("not a regular file"), "{err}");

    assert!(!dir.join(".horizon/restore").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn restore_refuses_an_open_world_under_session_lock() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-restore-lock-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let config = Config::default();
    let world = dir.join("world");
    let nether = world.join("dimensions/minecraft/the_nether/chunks.horizon/r.0.0.sr");
    std::fs::create_dir_all(nether.parent().unwrap()).unwrap();
    std::fs::write(world.join("level.dat"), native_guard_bytes()).unwrap();
    std::fs::write(world.join(world_storage::NATIVE_LEVEL), b"before").unwrap();
    std::fs::write(&nether, b"nether-before").unwrap();

    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_792_000_200);
    let name = file_name(t, Some("locked")).unwrap();
    create(&dir, &config, &name).unwrap();

    let session = SessionLock::acquire(&world).unwrap();
    let err_full = restore_at(&dir, &config, &name, t).unwrap_err();
    assert!(err_full.contains("already open"), "{err_full}");
    let err_dim = restore_dimension(&dir, &config, &name, "the_nether").unwrap_err();
    assert!(err_dim.contains("already open"), "{err_dim}");
    assert!(!dir.join(".horizon/restore").exists());
    drop(session);

    // Once the lock is released, restore succeeds.
    assert!(restore_at(&dir, &config, &name, t).unwrap().is_some());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn restore_keeps_session_lock_across_both_replacement_phases_and_rolls_back() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-restore-lock-phases-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let config = Config::default();
    let world = dir.join("world");
    let store = world.join("dimensions/minecraft/overworld/chunks.horizon");
    std::fs::create_dir_all(&store).unwrap();
    let guard = native_guard_bytes();
    std::fs::write(world.join("level.dat"), &guard).unwrap();
    std::fs::write(world.join(world_storage::NATIVE_LEVEL), b"before").unwrap();
    std::fs::write(store.join("r.0.0.sr"), b"region-before").unwrap();
    std::fs::write(world.join("extra.txt"), b"from-backup").unwrap();

    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_792_000_300);
    let name = file_name(t, Some("phases")).unwrap();
    create(&dir, &config, &name).unwrap();

    // Remove session.lock (normal post-restore state) and modify the world.
    let _ = std::fs::remove_file(world.join("session.lock"));
    let _ = std::fs::remove_file(world.join("extra.txt"));
    std::fs::write(world.join(world_storage::NATIVE_LEVEL), b"after").unwrap();
    std::fs::write(store.join("r.0.0.sr"), b"region-after").unwrap();

    // Both before moving the old world aside and between move-aside and install,
    // `world/session.lock` stays exclusively held so another opener is rejected.
    let mut saw_before = false;
    let mut saw_after = false;
    let moved = restore_at_with_hook(&dir, &config, &name, t, |phase| match phase {
        RestorePhase::BeforeMoveAside => {
            saw_before = true;
            assert!(SessionLock::is_locked(&world));
            assert!(SessionLock::acquire(&world).is_err());
            assert!(SessionLock::acquire_existing(&world).is_err());
        }
        RestorePhase::AfterMoveAside => {
            saw_after = true;
            assert!(world.is_dir());
            assert!(!world.join(world_storage::NATIVE_LEVEL).exists());
            assert!(SessionLock::is_locked(&world));
            assert!(SessionLock::acquire(&world).is_err());
            assert!(SessionLock::acquire_existing(&world).is_err());
        }
    })
    .unwrap()
    .unwrap();
    assert!(saw_before && saw_after);
    assert!(world.join("session.lock").exists());
    assert!(!SessionLock::is_locked(&world));
    assert_eq!(
        std::fs::read(world.join(world_storage::NATIVE_LEVEL)).unwrap(),
        b"before"
    );
    assert_eq!(
        std::fs::read(moved.join(world_storage::NATIVE_LEVEL)).unwrap(),
        b"after"
    );
    // After restore completes, the world can be opened cleanly again.
    drop(SessionLock::acquire(&world).unwrap());

    // Keep the exact same `session.lock` inode in place across restore/rollback on Unix
    // so concurrent openers can never lock an unlinked vs. recreated lock file.
    #[cfg(unix)]
    let lock_inode_before = {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(world.join("session.lock")).unwrap().ino()
    };

    // If installing a restored entry fails mid-swap, all displaced entries roll back cleanly
    // under the lock without losing the current world.
    std::fs::write(world.join(world_storage::NATIVE_LEVEL), b"current-kept").unwrap();
    let _ = std::fs::remove_file(world.join("extra.txt"));
    let blocker = world.join("extra.txt");
    let err = restore_at_with_hook(
        &dir,
        &config,
        &name,
        t + std::time::Duration::from_secs(1),
        |phase| {
            if matches!(phase, RestorePhase::AfterMoveAside) {
                assert!(SessionLock::is_locked(&world));
                // A non-empty directory at `world/extra.txt` blocks renaming the backup's file.
                std::fs::create_dir_all(blocker.join("keep")).unwrap();
            }
        },
    )
    .unwrap_err();
    assert!(err.contains("putting the backup in place"), "{err}");
    assert_eq!(
        std::fs::read(world.join(world_storage::NATIVE_LEVEL)).unwrap(),
        b"current-kept"
    );
    assert!(world.join("session.lock").exists());
    assert!(!SessionLock::is_locked(&world));
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let lock_inode_after = std::fs::metadata(world.join("session.lock")).unwrap().ino();
        assert_eq!(lock_inode_after, lock_inode_before);
    }
    assert!(!dir.join(".horizon/restore").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}
