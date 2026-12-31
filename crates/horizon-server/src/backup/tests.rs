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

#[test]
fn the_newest_automatic_backup_has_an_age() {
    let dir = std::env::temp_dir().join(format!("horizon-backup-age-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(DIR)).unwrap();
    std::fs::write(dir.join(config::FILE), "").unwrap();
    let config = Config::load(&dir).unwrap();
    let secs = std::time::Duration::from_secs;
    let made = SystemTime::UNIX_EPOCH + secs(1_792_000_000);
    let put = |name: String| std::fs::write(dir.join(DIR).join(name), "").unwrap();
    assert_eq!(auto_age(&dir, &config, made), None);
    // A backup made by hand, however new, is not the automatic one.
    put(file_name(made + secs(500), None).unwrap());
    assert_eq!(auto_age(&dir, &config, made), None);
    // Neither is a folder with such a name, alone or beside an older backup.
    std::fs::create_dir(dir.join(DIR).join("2099-01-01_00-00-00-auto.zip")).unwrap();
    assert_eq!(auto_age(&dir, &config, made), None);
    put(auto_name(made));
    put(auto_name(made - secs(86_400)));
    assert_eq!(auto_age(&dir, &config, made + secs(7200)), Some(secs(7200)));
    // The clock was set back.
    assert_eq!(auto_age(&dir, &config, made - secs(60)), Some(secs(0)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_new_backup_clears_the_ones_that_were_cut_off() {
    let dir = std::env::temp_dir().join(format!("horizon-backup-part-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(DIR)).unwrap();
    std::fs::write(dir.join(config::FILE), "").unwrap();
    let config = Config::load(&dir).unwrap();
    let day = std::time::Duration::from_secs(25 * 60 * 60);
    let put = |name: &str, age| {
        let file = File::create(dir.join(DIR).join(name)).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    };
    put("2026-10-14_17-46-40-auto.zip.part", day);
    // Another process may still write this one, and that one is not a backup's.
    put(
        "2026-10-15_17-46-40-auto.zip.part",
        std::time::Duration::ZERO,
    );
    put("mine.zip.part", day);
    // A backup's name takes no dot.
    put("2026-10-14_17-46-40-notes.txt.zip.part", day);
    create(&dir, &config, "2026-10-16_17-46-40-auto.zip").unwrap();
    let mut left: Vec<String> = std::fs::read_dir(dir.join(DIR))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(
        left,
        [
            "2026-10-14_17-46-40-notes.txt.zip.part",
            "2026-10-15_17-46-40-auto.zip.part",
            "2026-10-16_17-46-40-auto.zip",
            "mine.zip.part"
        ]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn exact_backup_name_wins_over_zip_extension_shorthand() {
    // list_in orders names descending, so the double extension sorts first.
    let mut backups = [
        "world.zip.zip",
        "world.zip",
        "single.zip",
        "2026-11-02_00-00-00-snapshot.zip",
        "2026-11-01_00-00-00-snapshot.zip",
    ]
    .map(|name| Backup {
        name: name.into(),
        bytes: 1,
    });
    let where_ = "backups/";
    assert_eq!(find_in(&backups, where_, "world").unwrap(), "world.zip");
    assert_eq!(
        find_in(&backups, where_, "world.zip.zip").unwrap(),
        "world.zip.zip"
    );
    // An extensionless shorthand still works even if the name contains a dot.
    assert_eq!(
        find_in(&backups[..1], where_, "world.zip").unwrap(),
        "world.zip.zip"
    );
    assert_eq!(find_in(&backups, where_, "sing").unwrap(), "single.zip");
    assert!(find_in(&backups, where_, "2026-11").is_err());
    assert_eq!(
        find_in(&backups, where_, "snapshot").unwrap(),
        "2026-11-02_00-00-00-snapshot.zip"
    );
    assert!(find_in(&backups, where_, "missing").is_err());
    assert!(find_in(&backups, where_, " ").is_err());

    // A precise filename must win, regardless of iteration order.
    assert_eq!(find_in(&backups, where_, "world.zip").unwrap(), "world.zip");
    backups.swap(0, 1);
    assert_eq!(find_in(&backups, where_, "world.zip").unwrap(), "world.zip");
}

#[test]
fn a_directory_error_after_a_readable_file_stops_the_backup_walk() {
    let dir = std::env::temp_dir().join(format!("horizon-backup-entry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("level.dat"), b"level").unwrap();
    let entries = std::fs::read_dir(&dir)
        .unwrap()
        .chain([Err(io::Error::other("directory read failed"))]);
    let mut files = Vec::new();
    let error = list_entries(&dir, "world", &mut files, entries).unwrap_err();
    assert!(error.contains(&dir.display().to_string()), "{error}");
    assert!(error.contains("directory read failed"), "{error}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn files_compressed_at_once_are_the_worlds_files_in_order() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-backup-parallel-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let world = dir.join("world");
    std::fs::create_dir_all(world.join("region")).unwrap();
    // Sizes that finish out of order: a large first file, then small and empty ones.
    let mut expected = Vec::new();
    for (i, size) in [3_000_000, 0, 10, 700_000, 1, 40_000, 2, 90, 5_000, 6]
        .into_iter()
        .enumerate()
    {
        let bytes: Vec<u8> = (0..size).map(|n| (n * 31 % 251) as u8 ^ i as u8).collect();
        let name = format!("region/r.{i}.0.mca");
        std::fs::write(world.join(&name), &bytes).unwrap();
        expected.push((format!("world/{name}"), bytes));
    }
    let mut files = Vec::new();
    list_files(&world, "world", &mut files).unwrap();
    // Room for every file at once, and a budget the larger files don't fit in.
    for budget in [IN_FLIGHT, 500_000] {
        let path = dir.join("out.zip");
        let mut zip = ZipWriter::new(BufWriter::new(File::create(&path).unwrap()));
        add_files(&mut zip, &files, 4, budget).unwrap();
        zip.finish().unwrap().into_inner().unwrap();

        let mut zip = ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let held: Vec<_> = (0..zip.len())
            .map(|i| {
                let mut entry = zip.by_index(i).unwrap();
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
                (entry.name().unwrap().into_owned(), bytes)
            })
            .collect();
        assert!(
            held == expected,
            "names or bytes differ with {budget} in flight"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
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

#[test]
fn a_backup_refuses_a_read_error_without_replacing_a_good_archive() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-backup-read-error-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let config = Config::default();
    let ops = dir.join("ops.json");
    std::fs::write(&ops, b"[]").unwrap();

    // Missing optional lists are fine; an existing readable list must be archived.
    let good = create(&dir, &config, "good.zip").unwrap();
    let original = std::fs::read(&good).unwrap();
    let mut zip = ZipArchive::new(File::open(&good).unwrap()).unwrap();
    let mut bytes = Vec::new();
    zip.by_name("ops.json")
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes, b"[]");
    assert!(zip.by_name("whitelist.json").is_err());
    drop(zip);

    // A directory in place of a list is a deterministic read error, even as root.
    std::fs::remove_file(&ops).unwrap();
    std::fs::create_dir(&ops).unwrap();
    let error = create(&dir, &config, "broken.zip").unwrap_err();
    assert!(error.contains(&ops.display().to_string()), "{error}");
    assert!(!dir.join(DIR).join("broken.zip").exists());
    assert!(!dir.join(DIR).join("broken.zip.part").exists());
    assert_eq!(std::fs::read(&good).unwrap(), original);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_backup_distinguishes_a_missing_list_from_a_dangling_link() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-backup-dangling-list-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let config = Config::default();
    let ops = dir.join("ops.json");
    let target = dir.join("linked-list.json");
    std::os::unix::fs::symlink(&target, &ops).unwrap();
    let error = create(&dir, &config, "dangling.zip").unwrap_err();
    assert!(error.contains(&ops.display().to_string()), "{error}");
    assert!(!dir.join(DIR).join("dangling.zip").exists());
    assert!(!dir.join(DIR).join("dangling.zip.part").exists());

    // A readable linked list, as before, is included under the settings file's name.
    std::fs::write(&target, b"[]").unwrap();
    let path = create(&dir, &config, "linked.zip").unwrap();
    let mut zip = ZipArchive::new(File::open(path).unwrap()).unwrap();
    let mut bytes = Vec::new();
    zip.by_name("ops.json")
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes, b"[]");
    drop(zip);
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
    assert_eq!(list(&dir, &config).len(), 1);
    let mut archive = ZipArchive::new(File::open(dir.join(DIR).join(&name)).unwrap()).unwrap();
    assert!(archive.by_name("world/session.lock").is_err());
    // The world changes, then the backup comes back.
    std::fs::write(world.join("level.dat"), b"after").unwrap();
    let moved = restore(&dir, &config, &find(&dir, &config, &name[..10]).unwrap())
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
    assert_eq!(prune(&dir, &config, 1).len(), 2);
    let left: Vec<String> = list(&dir, &config).into_iter().map(|b| b.name).collect();
    assert_eq!(left.len(), 2);
    assert!(left.iter().any(|n| n.ends_with("-manual.zip")));
    // A backup is found by its name, or the newest with a label.
    assert_eq!(find(&dir, &config, "manual").unwrap(), name);
    assert_eq!(find(&dir, &config, &left[0]).unwrap(), left[0]);
    assert_eq!(
        find(&dir, &config, left[0].trim_end_matches(".zip")).unwrap(),
        left[0]
    );
    assert_eq!(find(&dir, &config, "auto").unwrap(), left[0]);
    assert!(find(&dir, &config, "nothing").is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_custom_backup_folder_is_used_for_backups_restores_and_rollbacks() {
    let root = std::env::temp_dir().join(format!(
        "horizon-server-custom-backup-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let server = root.join("server");
    let archive = root.join("archive");
    let world = server.join("world");
    let nether = world.join("dimensions/minecraft/the_nether/region/r.0.0.mca");
    for (file, bytes) in [
        (world.join("level.dat"), b"backup-level".as_slice()),
        (world.join("region/r.0.0.mca"), b"backup-region".as_slice()),
        (nether.clone(), b"backup-nether".as_slice()),
    ] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    }
    let mut config = Config::default();
    config.backups.path = archive.to_string_lossy().into_owned();
    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_792_000_500);
    let name = file_name(t, Some("archive")).unwrap();
    let made = create(&server, &config, &name).unwrap();
    assert_eq!(made, archive.join(&name));
    assert!(!server.join(DIR).exists());
    assert_eq!(list(&server, &config).len(), 1);
    assert_eq!(find(&server, &config, "archive").unwrap(), name);

    std::fs::write(world.join("level.dat"), b"changed-level").unwrap();
    std::fs::write(&nether, b"changed-nether").unwrap();
    let moved = restore_at(&server, &config, &name, t).unwrap().unwrap();
    assert!(moved.starts_with(archive.join(format!("replaced-{}", stamp(t)))));
    assert_eq!(
        std::fs::read(world.join("level.dat")).unwrap(),
        b"backup-level"
    );
    assert!(
        archive
            .join(format!("replaced-{}", stamp(t)))
            .join("world/level.dat")
            .is_file()
    );

    std::fs::write(&nether, b"changed-again").unwrap();
    let moved = restore_dimension(&server, &config, &name, "the_nether")
        .unwrap()
        .unwrap();
    assert!(moved.starts_with(&archive));
    assert_eq!(std::fs::read(&nether).unwrap(), b"backup-nether");
    assert_eq!(
        std::fs::read(world.join("level.dat")).unwrap(),
        b"backup-level"
    );

    for i in 0..3 {
        let later = t + std::time::Duration::from_secs(10 + i);
        create(&server, &config, &auto_name(later)).unwrap();
    }
    assert_eq!(prune(&server, &config, 1).len(), 2);
    assert!(!server.join(DIR).exists());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn old_replaced_worlds_are_pruned_by_replaced_keep() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-server-replaced-keep-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let mut config = Config::default();
    let world = dir.join("world");
    let nether = world.join("dimensions/minecraft/the_nether/region/r.0.0.mca");
    std::fs::create_dir_all(nether.parent().unwrap()).unwrap();
    std::fs::write(world.join("level.dat"), b"level").unwrap();
    std::fs::write(&nether, b"nether-before").unwrap();
    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    let name = file_name(t, Some("base")).unwrap();
    create(&dir, &config, &name).unwrap();

    // `replaced_keep = 0` keeps every replaced world.
    let first = restore_at(&dir, &config, &name, t + std::time::Duration::from_secs(1))
        .unwrap()
        .unwrap();
    assert!(first.exists());
    config.backups.replaced_keep = 2;
    let second = restore_at(&dir, &config, &name, t + std::time::Duration::from_secs(2))
        .unwrap()
        .unwrap();
    assert!(first.exists() && second.exists());
    // A folder with another name is not ours to delete.
    let notes = dir.join(DIR).join("replaced-notes");
    std::fs::create_dir_all(notes.join("keep")).unwrap();
    let third = restore_at(&dir, &config, &name, t + std::time::Duration::from_secs(3))
        .unwrap()
        .unwrap();
    assert!(!first.exists(), "the oldest is pruned");
    assert!(second.exists() && third.exists());
    assert!(notes.join("keep").exists());

    // Dimension restores prune the same way.
    std::fs::write(&nether, b"nether-after").unwrap();
    for old in [
        "replaced-2000-01-01_00-00-00",
        "replaced-2000-01-02_00-00-00",
    ] {
        std::fs::create_dir_all(dir.join(DIR).join(old).join("world")).unwrap();
        mark_made(&dir.join(DIR).join(old), "world").unwrap();
    }
    config.backups.replaced_keep = 1;
    let moved = restore_dimension(&dir, &config, &name, "the_nether")
        .unwrap()
        .unwrap();
    assert!(moved.exists());
    assert!(!dir.join(DIR).join("replaced-2000-01-01_00-00-00").exists());
    assert!(!dir.join(DIR).join("replaced-2000-01-02_00-00-00").exists());
    assert!(!second.exists() && !third.exists());

    // The folder just created is protected even if its clock stamp sorts older than others.
    let future = dir.join(DIR).join("replaced-2030-01-01_00-00-00");
    std::fs::create_dir_all(future.join("world")).unwrap();
    mark_made(&future, "world").unwrap();
    config.backups.replaced_keep = 1;
    let protected = restore_at(&dir, &config, &name, t + std::time::Duration::from_secs(4))
        .unwrap()
        .unwrap();
    assert!(protected.exists(), "the newly displaced world is kept");
    assert!(
        !future.exists(),
        "older history beyond the kept slot is pruned"
    );

    // A world named like history, with the backups beside it: never pruned.
    let mut beside = config.clone();
    beside.backups.path = ".".into();
    beside.world.name = "replaced-2020-01-01_00-00-00".into();
    let live = dir.join(&beside.world.name);
    std::fs::create_dir(&live).unwrap();
    mark_made(&live, "world").unwrap();
    std::fs::write(live.join("level.dat"), b"live").unwrap();
    create(&dir, &beside, "beside.zip").unwrap();
    let later = t + std::time::Duration::from_secs(5);
    restore_at(&dir, &beside, "beside.zip", later).unwrap();
    assert_eq!(std::fs::read(live.join("level.dat")).unwrap(), b"live");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What only looks like a restore's own folder is never deleted: neither history nor scratch.
#[test]
fn a_restore_deletes_only_folders_it_made() {
    let dir = std::env::temp_dir().join(format!("horizon-server-foreign-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut config = Config::default();
    config.backups.replaced_keep = 1;
    let world = dir.join("world");
    let internal = dir.join(".horizon");
    std::fs::create_dir_all(&world).unwrap();
    std::fs::create_dir_all(&internal).unwrap();
    std::fs::write(world.join("level.dat"), b"level").unwrap();
    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    let name = file_name(t, Some("base")).unwrap();
    create(&dir, &config, &name).unwrap();
    let mut keeps = Vec::new();
    let mut keep = |file: PathBuf| {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"theirs").unwrap();
        keeps.push(file);
    };

    // History: without the mark; with it, but another world in it, beside or inside the replaced one.
    let history = |day: u32| {
        dir.join(DIR)
            .join(format!("replaced-2000-01-0{day}_00-00-00"))
    };
    keep(history(1).join("world/level.dat"));
    keep(history(2).join("other/level.dat"));
    keep(history(3).join("world/saves/other/session.lock"));
    for day in [2, 3] {
        mark_made(&history(day), "world").unwrap();
    }
    // One of ours, with a world's usual files in it.
    std::fs::create_dir_all(history(4).join("world/region")).unwrap();
    std::fs::write(history(4).join("world/level.dat"), b"old").unwrap();
    mark_made(&history(4), "world").unwrap();
    // Scratch: without the mark, and with it but a link out of it.
    keep(internal.join("restore/notes.txt"));
    std::fs::create_dir(internal.join("restore-3")).unwrap();
    mark_made(&internal.join("restore-3"), "world").unwrap();
    #[cfg(unix)]
    {
        keep(dir.join("elsewhere/notes.txt"));
        let link = internal.join("restore-2/world/link");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        mark_made(&internal.join("restore-2"), "world").unwrap();
        std::os::unix::fs::symlink(dir.join("elsewhere"), &link).unwrap();
        // A link named like history, to a folder with the mark.
        std::fs::create_dir(dir.join("marked")).unwrap();
        mark_made(&dir.join("marked"), "world").unwrap();
        keep(dir.join("marked/notes.txt"));
        std::os::unix::fs::symlink(dir.join("marked"), history(5)).unwrap();
    }

    let moved = restore_at(&dir, &config, &name, t + std::time::Duration::from_secs(1))
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read(moved.join("level.dat")).unwrap(), b"level");
    for file in keeps {
        assert_eq!(std::fs::read(&file).unwrap(), b"theirs", "{file:?}");
    }
    assert!(!history(4).exists(), "ours is pruned");
    assert!(!internal.join("restore-3").exists(), "ours is cleaned up");
    #[cfg(unix)]
    assert!(internal.join("restore-2/world/link").exists() && exists(&history(5)));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A dimension may be named as the world's lock file, which a swap leaves alone.
#[test]
fn a_dimension_named_session_lock_comes_back_too() {
    let dir = std::env::temp_dir().join(format!("horizon-server-dim-lock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let swap = Swap {
        world: "world".into(),
        scratch: SCRATCH.into(),
        live: "world/dimensions/example".into(),
        new: Path::new(SCRATCH).join("world/dimensions/example"),
        old: ".horizon/replaced-2026-01-01_00-00-00/world/dimensions/example".into(),
        names: vec!["session.lock".into()],
    };
    // Cut short after the old dimension went aside.
    for (folder, text) in [(&swap.old, "old"), (&swap.new, "backup")] {
        let folder = dir.join(folder).join("session.lock");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("r.0.0.mca"), text).unwrap();
    }
    std::fs::create_dir_all(dir.join(&swap.live)).unwrap();
    std::fs::write(dir.join(SWAP), serde_json::to_vec(&swap).unwrap()).unwrap();
    assert!(recover(&dir).unwrap().is_some());
    let back = dir.join(&swap.live).join("session.lock/r.0.0.mca");
    assert_eq!(std::fs::read(back).unwrap(), b"old");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn backup_path_override_prefers_the_flag_then_the_environment() {
    assert_eq!(
        choose_override(Some("flag"), Some("env")).as_deref(),
        Some("flag")
    );
    assert_eq!(choose_override(None, Some("env")).as_deref(), Some("env"));
    assert_eq!(
        choose_override(Some(" "), Some("env")).as_deref(),
        Some("env")
    );
    assert_eq!(choose_override(None, Some("")), None);
    let mut config = Config::default();
    config.backups.path = "/mnt/hdd/backups".into();
    assert_eq!(
        effective_path_for(&config, None),
        "/mnt/hdd/backups",
        "the configured path is used without an override"
    );
    assert_eq!(
        effective_path_for(&config, Some("override")),
        "override",
        "the flag or environment wins over server.toml"
    );
}

/// Every file under `dir` with its text, for comparing whole worlds.
fn tree(dir: &Path) -> std::collections::BTreeMap<String, String> {
    let mut files = Vec::new();
    list_files(dir, "world", &mut files).unwrap();
    files
        .into_iter()
        .map(|(path, name)| (name, std::fs::read_to_string(path).unwrap()))
        .collect()
}

#[test]
fn a_restore_killed_at_any_point_leaves_the_old_world_whole() {
    let dir = std::env::temp_dir().join(format!("horizon-server-killed-{}", std::process::id()));
    let config = Config::default();
    let world = dir.join("world");
    let write = |name: &str, text: &str| {
        let file = world.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_792_000_800);
    let name = file_name(t, Some("killed")).unwrap();
    let mut killed = 0;
    for after in 1.. {
        let _ = std::fs::remove_dir_all(&dir);
        for file in ["level.dat", "region/r.0.0.mca", "only-in-backup/a.dat"] {
            write(file, "backup");
        }
        create(&dir, &config, &name).unwrap();
        std::fs::remove_dir_all(world.join("only-in-backup")).unwrap();
        for file in ["level.dat", "region/r.0.0.mca", "only-now/b.dat"] {
            write(file, "now");
        }
        let now = tree(&world);
        let mut renames = 0;
        let restored = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            restore_at_with_hook(&dir, &config, &name, t, |phase| {
                renames += usize::from(matches!(phase, RestorePhase::Renamed));
                assert!(renames < after, "killed");
            })
        }));
        if let Ok(done) = restored {
            done.unwrap();
            break;
        }
        killed += 1;
        assert!(
            create(&dir, &config, "half.zip").is_err(),
            "no backup of half a world"
        );
        assert!(restore_at(&dir, &config, &name, t).is_err());
        // The undo is killed too, after its first step.
        let installed = world.join("only-in-backup");
        if installed.exists() {
            std::fs::rename(&installed, dir.join(SCRATCH).join("world/only-in-backup")).unwrap();
        }
        assert!(recover(&dir).unwrap().is_some());
        assert_eq!(tree(&world), now, "killed after {after} renames");
        assert!(recover(&dir).unwrap().is_none(), "undone once");
        assert!(left_over(&dir).is_empty());
        assert!(!dir.join(SCRATCH).exists());
    }
    // Three entries of the old world and three of the backup's.
    assert_eq!(killed, 6);
    assert_eq!(tree(&world)["world/only-in-backup/a.dat"], "backup");
    assert!(!world.join("only-now").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_backup_folder_belongs_to_one_server() {
    let root = std::env::temp_dir().join(format!("horizon-server-owner-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut config = Config::default();
    config.backups.path = root.join("drive").to_string_lossy().into_owned();
    let server = |name: &str| {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("world")).unwrap();
        std::fs::write(dir.join("world/level.dat"), name).unwrap();
        std::fs::write(dir.join(horizon_server_launch::config::FILE), "").unwrap();
        dir
    };
    let (first, second) = (server("first"), server("second"));
    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_792_000_900);
    create(&first, &config, &auto_name(t)).unwrap();
    let error = create(&second, &config, &file_name(t, None).unwrap()).unwrap_err();
    assert!(error.contains("its own backup folder"), "{error}");
    assert!(restore(&second, &config, &auto_name(t)).is_err());
    assert!(prune(&second, &config, 0).is_empty());
    assert_eq!(
        std::fs::read(second.join("world/level.dat")).unwrap(),
        b"second"
    );
    // The first server is lost: a new one takes its backups over.
    std::fs::remove_dir_all(&first).unwrap();
    restore(&second, &config, &auto_name(t)).unwrap();
    assert_eq!(
        std::fs::read(second.join("world/level.dat")).unwrap(),
        b"first"
    );
    std::fs::remove_dir_all(&root).unwrap();
}

/// A server's plain `backups/` and folders that only look like it.
#[cfg(unix)]
#[test]
fn a_linked_default_folder_and_another_servers_own_belong_to_one_server_too() {
    let root = std::env::temp_dir().join(format!("horizon-server-linked-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let server = |name: &str| {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("world")).unwrap();
        std::fs::write(dir.join("world/level.dat"), name).unwrap();
        std::fs::write(dir.join(horizon_server_launch::config::FILE), "").unwrap();
        dir
    };
    let (first, second, third) = (server("first"), server("second"), server("third"));
    let drive = root.join("drive");
    std::fs::create_dir(&drive).unwrap();
    for dir in [&first, &second] {
        std::os::unix::fs::symlink(&drive, dir.join(DIR)).unwrap();
    }
    let config = Config::default();
    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_792_001_000);
    create(&first, &config, &auto_name(t)).unwrap();
    assert!(create(&second, &config, "2.zip").is_err());
    assert!(restore(&second, &config, &auto_name(t)).is_err());
    assert!(prune(&second, &config, 0).is_empty());
    assert!(drive.join(auto_name(t)).exists());
    assert_eq!(prune(&first, &config, 0), [auto_name(t)]);

    // The third server's own folder holds no claim, and the first can't be sent there.
    create(&third, &config, &auto_name(t)).unwrap();
    assert!(!third.join(DIR).join(OWNER).exists());
    let mut astray = Config::default();
    astray.backups.path = third.join(DIR).to_string_lossy().into_owned();
    let error = create(&first, &astray, "3.zip").unwrap_err();
    assert!(
        error.contains("a subfolder for each server works"),
        "{error}"
    );
    astray.backups.path = third.join(DIR).join("first").to_string_lossy().into_owned();
    create(&first, &astray, "3.zip").unwrap();

    // A claim that is a link is not written through.
    let other = root.join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(root.join("precious"), "text").unwrap();
    std::os::unix::fs::symlink(root.join("precious"), other.join(OWNER)).unwrap();
    astray.backups.path = other.to_string_lossy().into_owned();
    assert!(create(&first, &astray, "4.zip").is_err());
    assert_eq!(std::fs::read(root.join("precious")).unwrap(), b"text");
    std::fs::remove_dir_all(&root).unwrap();
}

/// A claim that isn't an absolute folder (an empty file, or a path that only resolves from where the
/// process happens to run) was looked up from the working directory: a server started from its own folder
/// found its own `server.toml` there and was refused its backup folder for good.
#[cfg(unix)]
#[test]
fn a_claim_that_is_no_absolute_folder_names_no_server() {
    let root = std::env::temp_dir().join(format!("horizon-server-claim-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let server = |name: &str| {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("world")).unwrap();
        std::fs::write(dir.join("world/level.dat"), name).unwrap();
        std::fs::write(dir.join(horizon_server_launch::config::FILE), "").unwrap();
        dir
    };
    let (first, second) = (server("first"), server("second"));
    let drive = root.join("drive");
    std::fs::create_dir(&drive).unwrap();
    let mut config = Config::default();
    config.backups.path = drive.to_string_lossy().into_owned();
    // The second server's folder as seen from the working directory: `../../…/second`.
    let here = std::env::current_dir().unwrap().canonicalize().unwrap();
    let mut from_here: PathBuf = here.components().skip(1).map(|_| "..").collect();
    from_here.push(second.canonicalize().unwrap().strip_prefix("/").unwrap());
    assert!(
        from_here
            .join(horizon_server_launch::config::FILE)
            .is_file()
    );
    let claims = [
        String::new(),
        "\n".into(),
        format!("{}\n", from_here.display()),
    ];
    for (n, text) in claims.iter().enumerate() {
        std::fs::write(drive.join(OWNER), text).unwrap();
        create(&first, &config, &format!("{n}.zip")).unwrap();
        let owner = std::fs::read_to_string(drive.join(OWNER)).unwrap();
        assert_eq!(Path::new(owner.trim()), first.canonicalize().unwrap());
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn one_of_two_servers_gets_a_folder_both_claim_at_once() {
    let root = std::env::temp_dir().join(format!("horizon-server-race-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let servers: Vec<PathBuf> = (0..4).map(|n| root.join(format!("server-{n}"))).collect();
    for dir in &servers {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(horizon_server_launch::config::FILE), "").unwrap();
    }
    for round in 0..200 {
        let folder = root.join(format!("drive-{round}"));
        std::fs::create_dir(&folder).unwrap();
        // Every other folder was a server's that is gone.
        if round % 2 == 1 {
            std::fs::write(folder.join(OWNER), "/gone/server\n").unwrap();
        }
        let start = std::sync::Barrier::new(servers.len());
        let won = std::thread::scope(|scope| {
            let claims: Vec<_> = (servers.iter())
                .map(|dir| {
                    scope.spawn(|| {
                        start.wait();
                        claim(dir, &folder).is_ok()
                    })
                })
                .collect();
            (claims.into_iter())
                .map(|claim| claim.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(won.iter().filter(|won| **won).count(), 1, "round {round}");
        let owner = std::fs::read_to_string(folder.join(OWNER)).unwrap();
        let winner = &servers[won.iter().position(|won| *won).unwrap()];
        assert_eq!(Path::new(owner.trim()), winner.canonicalize().unwrap());
    }
    std::fs::remove_dir_all(&root).unwrap();
}

/// A file of an earlier restore that can't be deleted (open on Windows; here in a read-only folder).
#[cfg(unix)]
#[test]
fn a_leftover_of_an_earlier_restore_never_reaches_the_world() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("horizon-server-stuck-{}", std::process::id()));
    let config = Config::default();
    let world = dir.join("world");
    let nether = world.join("dimensions/minecraft/the_nether/region");
    std::fs::create_dir_all(&nether).unwrap();
    std::fs::write(world.join("level.dat"), "backup").unwrap();
    std::fs::write(nether.join("r.0.0.mca"), "backup").unwrap();
    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_792_001_100);
    let name = file_name(t, None).unwrap();
    create(&dir, &config, &name).unwrap();
    let good = tree(&world);

    let stuck = dir
        .join(SCRATCH)
        .join("world/dimensions/minecraft/the_nether/region");
    std::fs::create_dir_all(&stuck).unwrap();
    std::fs::write(stuck.join("r.9.9.mca"), "stale").unwrap();
    mark_made(&dir.join(SCRATCH), "world").unwrap();
    let mode = |mode| std::fs::set_permissions(&stuck, PermissionsExt::from_mode(mode)).unwrap();
    mode(0o555);
    if std::fs::remove_file(stuck.join("r.9.9.mca")).is_ok() {
        return; // root deletes it anyway
    }
    restore_at(&dir, &config, &name, t).unwrap();
    assert_eq!(tree(&world), good);
    restore_dimension(&dir, &config, &name, "the_nether").unwrap();
    assert_eq!(tree(&world), good);
    mode(0o755);
    restore_at(&dir, &config, &name, t + std::time::Duration::from_secs(1)).unwrap();
    assert!(!dir.join(SCRATCH).exists() && !dir.join(format!("{SCRATCH}-2")).exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_copied_entry_keeps_its_tree() {
    let root =
        std::env::temp_dir().join(format!("horizon-server-move-copy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let from = root.join("from");
    let to = root.join("to");
    std::fs::create_dir_all(from.join("region")).unwrap();
    std::fs::write(from.join("level.dat"), b"level").unwrap();
    std::fs::write(from.join("region/r.0.0.mca"), b"region").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("../level.dat", from.join("region/link")).unwrap();
    std::fs::create_dir(&to).unwrap();
    copy_folder(&from, &to).unwrap();
    assert_eq!(std::fs::read(to.join("level.dat")).unwrap(), b"level");
    assert_eq!(
        std::fs::read(to.join("region/r.0.0.mca")).unwrap(),
        b"region"
    );
    #[cfg(unix)]
    assert_eq!(
        std::fs::read_link(to.join("region/link")).unwrap(),
        Path::new("../level.dat")
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn restore_and_rollback_work_when_backups_are_on_another_filesystem() {
    use std::os::unix::fs::MetadataExt;
    let shm = Path::new("/dev/shm");
    if !shm.is_dir() {
        return;
    }
    let temp = std::env::temp_dir();
    let (Ok(local), Ok(remote)) = (std::fs::metadata(&temp), std::fs::metadata(shm)) else {
        return;
    };
    if local.dev() == remote.dev() {
        // This environment's temp dir is also on `/dev/shm`; the deterministic copy
        // fallback test above covers the cross-device move itself.
        return;
    }
    let server = temp.join(format!("horizon-server-xdev-server-{}", std::process::id()));
    let archive = shm.join(format!("horizon-server-xdev-backup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&server);
    let _ = std::fs::remove_dir_all(&archive);
    let world = server.join("world");
    let nether = world.join("dimensions/minecraft/the_nether/region/r.0.0.mca");
    for (file, bytes) in [
        (world.join("level.dat"), b"backup-level".as_slice()),
        (world.join("extra.txt"), b"from-backup".as_slice()),
        (nether.clone(), b"backup-nether".as_slice()),
    ] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    }
    let mut config = Config::default();
    config.backups.path = archive.to_string_lossy().into_owned();
    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_792_000_600);
    let name = file_name(t, Some("xdev")).unwrap();
    create(&server, &config, &name).unwrap();
    assert!(archive.join(&name).is_file());

    // Full restore moves the current world to the other filesystem and installs the backup.
    std::fs::write(world.join("level.dat"), b"changed-level").unwrap();
    let moved = restore_at(&server, &config, &name, t).unwrap().unwrap();
    assert!(moved.starts_with(&archive));
    assert_eq!(
        std::fs::read(world.join("level.dat")).unwrap(),
        b"backup-level"
    );
    assert_eq!(
        std::fs::read(moved.join("level.dat")).unwrap(),
        b"changed-level"
    );

    // A dimension restore moves the old dimension across filesystems too.
    std::fs::write(&nether, b"changed-nether").unwrap();
    let moved = restore_dimension(&server, &config, &name, "the_nether")
        .unwrap()
        .unwrap();
    assert!(moved.starts_with(&archive));
    assert_eq!(std::fs::read(&nether).unwrap(), b"backup-nether");
    assert_eq!(
        std::fs::read(moved.join("region/r.0.0.mca")).unwrap(),
        b"changed-nether"
    );

    // The other drive can't take the old world (here a socket can't be copied): the restore is done, and
    // the old world stays whole in the server folder.
    let socket = std::os::unix::net::UnixListener::bind(world.join("socket")).unwrap();
    std::fs::write(world.join("level.dat"), b"kept-here").unwrap();
    let later = t + std::time::Duration::from_secs(5);
    let moved = restore_at(&server, &config, &name, later).unwrap().unwrap();
    drop(socket);
    let aside = format!("replaced-{}", stamp(later));
    assert_eq!(left_over(&server), [server.join(".horizon").join(&aside)]);
    assert_eq!(
        std::fs::read(moved.join("level.dat")).unwrap(),
        b"kept-here"
    );
    assert_eq!(
        std::fs::read(world.join("level.dat")).unwrap(),
        b"backup-level"
    );
    assert!(!archive.join(&aside).exists() && !archive.join(format!("{aside}.part")).exists());

    // A partial copy under the same name that is somebody else's stays, and so does the old world.
    let later = t + std::time::Duration::from_secs(6);
    let aside = format!("replaced-{}", stamp(later));
    let theirs = archive.join(format!("{aside}.part")).join("theirs");
    std::fs::create_dir_all(&theirs).unwrap();
    std::fs::write(world.join("level.dat"), b"kept-here-too").unwrap();
    let moved = restore_at(&server, &config, &name, later).unwrap().unwrap();
    assert!(moved.starts_with(server.join(".horizon").join(&aside)));
    assert_eq!(
        std::fs::read(moved.join("level.dat")).unwrap(),
        b"kept-here-too"
    );
    assert!(theirs.exists() && !archive.join(&aside).exists());

    // A failed install puts the displaced world back.
    let _ = std::fs::remove_file(world.join("extra.txt"));
    std::fs::write(world.join("level.dat"), b"current-kept").unwrap();
    let blocker = world.join("extra.txt");
    let err = restore_at_with_hook(
        &server,
        &config,
        &name,
        t + std::time::Duration::from_secs(1),
        |phase| {
            if matches!(phase, RestorePhase::AfterMoveAside) {
                std::fs::create_dir_all(blocker.join("keep")).unwrap();
            }
        },
    )
    .unwrap_err();
    assert!(err.contains("putting the backup in place"), "{err}");
    assert_eq!(
        std::fs::read(world.join("level.dat")).unwrap(),
        b"current-kept"
    );
    assert!(!server.join(".horizon/restore").exists());

    let _ = std::fs::remove_dir_all(&server);
    let _ = std::fs::remove_dir_all(&archive);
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
    let backup = find(&dir, &config, &name[..10]).unwrap();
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
    let config = Config::default();
    std::fs::create_dir_all(dir.join(DIR)).unwrap();
    let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let names = [
        auto_name(t),
        auto_name(t + std::time::Duration::from_secs(60)),
        file_name(t, Some("nightly-auto")).unwrap(),
    ];
    // As long as an automatic name, but no time in front; and one that is a folder.
    let lookalikes = [
        "world-before-update-auto.zip",
        "9999-99-99_99-99-99-auto.zip",
        "2099.01.01_00-00-00-auto.zip",
    ];
    assert_eq!(lookalikes.map(str::len), [names[0].len(); 3]);
    for name in names.iter().map(String::as_str).chain(lookalikes) {
        std::fs::write(dir.join(DIR).join(name), b"zip").unwrap();
    }
    std::fs::create_dir(dir.join(DIR).join("2099-01-01_00-00-00-auto.zip")).unwrap();
    // None of them takes the place of the newest automatic backup.
    assert_eq!(prune(&dir, &config, 1), [names[0].clone()]);
    assert_eq!(prune(&dir, &config, 0), [names[1].clone()]);
    assert!(dir.join(DIR).join(&names[2]).exists(), "kept: made by hand");
    assert!(
        lookalikes
            .iter()
            .all(|name| dir.join(DIR).join(name).exists())
    );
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
    let config = Config::default();
    std::fs::create_dir_all(dir.join(DIR)).unwrap();
    let test = "2026-11-01_00-00-00-test.zip";
    let my_test = "2026-11-02_00-00-00-my-test.zip";
    let update = "2026-11-03_00-00-00-before-update.zip";
    let nightly = "2026-11-04_00-00-00-nightly-auto.zip";
    for name in [test, my_test, update, nightly] {
        std::fs::write(dir.join(DIR).join(name), b"x").unwrap();
    }
    // The label `test` is the older file, not the newer one whose label ends with it.
    assert_eq!(find(&dir, &config, "test").unwrap(), test);
    assert_eq!(find(&dir, &config, "my-test").unwrap(), my_test);
    assert_eq!(find(&dir, &config, "before-update").unwrap(), update);
    assert_eq!(find(&dir, &config, "nightly-auto").unwrap(), nightly);
    // A label that only ends another one names no backup.
    assert!(find(&dir, &config, "update").is_err());
    assert!(find(&dir, &config, "auto").is_err());
    // The other ways in are as before: the file name, and a unique start of it.
    assert_eq!(find(&dir, &config, my_test).unwrap(), my_test);
    assert_eq!(find(&dir, &config, "2026-11-03").unwrap(), update);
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
    let config = Config::default();
    std::fs::create_dir_all(dir.join(DIR)).unwrap();
    let later = t + std::time::Duration::from_secs(60);
    let mut names = vec![auto_name(later)];
    names.extend(file_name(t, Some("auto")));
    for name in &names {
        std::fs::write(dir.join(DIR).join(name), b"zip").unwrap();
    }
    assert_eq!(prune(&dir, &config, 0), vec![auto_name(later)]);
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
        RestorePhase::Renamed => {}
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
