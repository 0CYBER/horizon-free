use super::*;
use chrono::TimeZone;

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "horizon-launcher-worlds-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

/// A world as the game saves it: a gzip level.dat with `data`'s fields under `Data`.
fn world(home: &Path, folder: &str, data: Vec<(&str, Tag)>) -> PathBuf {
    let dir = home.join("saves").join(folder);
    fs::create_dir_all(dir.join("region")).unwrap();
    let root = Tag::compound([("Data", Tag::compound(data))]);
    let bytes = nbt::write_named(
        &nbt::NamedTag {
            name: "".into(),
            tag: root,
        },
        Limits::default(),
    )
    .unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&bytes).unwrap();
    fs::write(dir.join("level.dat"), gz.finish().unwrap()).unwrap();
    fs::write(dir.join("region/r.0.0.mca"), [7u8; 1000]).unwrap();
    fs::write(dir.join(LOCK), "lock").unwrap();
    dir
}

fn name(n: &str) -> Tag {
    Tag::String(n.into())
}

#[test]
fn active_worlds_cannot_be_backed_up_copied_or_deleted() {
    let home = scratch("active-lock");
    let dir = world(&home, "Active", vec![("LevelName", name("Active"))]);
    let w = find(&home, "Active").unwrap();
    let game = fs::File::options()
        .write(true)
        .open(dir.join(LOCK))
        .unwrap();
    game.try_lock().unwrap();

    assert!(backup(&home, &w).is_err());
    assert!(copy(&w).is_err());
    assert!(delete(&w).is_err());
    assert!(!home.join("backups").exists());
    assert!(!home.join("saves/Active (1)").exists());
    assert_eq!(fs::read(dir.join("region/r.0.0.mca")).unwrap(), [7u8; 1000]);

    // As the game does when it closes; dropping alone could leave it held by a process another
    // test is starting.
    game.unlock().unwrap();
    drop(game);
    assert!(backup(&home, &w).unwrap().is_file());
    assert!(copy(&w).unwrap().path.is_dir());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn lists_what_each_world_is() {
    let home = scratch("list");
    let survival = world(
        &home,
        "Survival",
        vec![
            ("LevelName", name("My survival")),
            ("GameType", Tag::Int(0)),
            ("LastPlayed", Tag::Long(1_700_000_000_000)),
            ("Version", Tag::compound([("Name", name("26.3"))])),
        ],
    );
    fs::write(survival.join("icon.png"), "png").unwrap();
    world(
        &home,
        "Hard",
        vec![
            ("LevelName", name("Hard")),
            ("GameType", Tag::Int(0)),
            ("LastPlayed", Tag::Long(1_800_000_000_000)),
            (
                "difficulty_settings",
                Tag::compound([("hardcore", Tag::Byte(1))]),
            ),
        ],
    );
    world(
        &home,
        "Old",
        vec![
            ("GameType", Tag::Int(1)),
            ("hardcore", Tag::Byte(0)),
            ("LastPlayed", Tag::Long(1_600_000_000_000)),
        ],
    );
    fs::create_dir_all(home.join("saves/not a world")).unwrap();

    let all = list(&home);
    let names: Vec<&str> = all.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(names, ["Hard", "My survival", "Old"]);
    assert_eq!(all[0].mode, "Hardcore");
    assert_eq!(all[1].mode, "Survival");
    assert_eq!(all[1].folder, "Survival");
    assert_eq!(all[1].version.as_deref(), Some("26.3"));
    assert_eq!(all[1].icon, Some(survival.join("icon.png")));
    assert_eq!(
        all[1].last_played,
        UNIX_EPOCH + Duration::from_millis(1_700_000_000_000)
    );
    assert!(all[1].size >= 1000);
    // No LevelName: the folder's name.
    assert_eq!(all[2].mode, "Creative");
    assert_eq!(find(&home, "my SURVIVAL").unwrap().folder, "Survival");
    assert!(find(&home, "nope").is_err());
    // Accented names fold Unicode case too, as the lists sort them.
    world(&home, "Café", vec![("LevelName", name("Café"))]);
    assert_eq!(find(&home, "CAFÉ").unwrap().folder, "Café");
    assert_eq!(find(&home, "café").unwrap().folder, "Café");
    fs::remove_dir_all(&home).unwrap();
}

/// A world's picture is drawn made small, and one wider than any GPU's texture limit (20000 × 1,
/// under a kilobyte) not at all: GPUI's atlas added a max-size texture for it on every frame.
#[test]
fn a_world_picture_is_drawn_small_or_not_at_all() {
    let home = scratch("pictures");
    let dir = world(&home, "W", vec![("LevelName", name("W"))]);
    assert_eq!(icon_picture(&dir), None);
    fs::write(dir.join("icon.png"), crate::test_support::png(20000, 1)).unwrap();
    assert_eq!(icon_picture(&dir), None);
    fs::write(dir.join("icon.png"), crate::test_support::png(64, 64)).unwrap();
    let icon = icon_picture(&dir).unwrap();
    assert_eq!(crate::test_support::dimensions(&icon), (64, 64));
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_last_played_that_cannot_be_a_time_lists_the_world_with_its_files_time() {
    let home = scratch("bad-last-played");
    // i64::MAX milliseconds overflows SystemTime on Windows and every date format.
    for (folder, millis) in [("Huge", i64::MAX), ("Negative", -5_000)] {
        world(&home, folder, vec![("LastPlayed", Tag::Long(millis))]);
    }

    let all = list(&home);
    assert_eq!(all.len(), 2);
    for w in &all {
        let changed = fs::metadata(w.path.join("level.dat"))
            .and_then(|m| m.modified())
            .unwrap();
        assert_eq!(w.last_played, changed, "{}", w.folder);
    }
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_backup_is_named_and_laid_out_as_vanillas() {
    let home = scratch("backup");
    world(&home, "World", vec![("LevelName", name("World"))]);
    let w = find(&home, "World").unwrap();
    let at = chrono::Local
        .with_ymd_and_hms(2026, 10, 27, 1, 2, 3)
        .unwrap();
    let first = backup_at(&home, &w, at).unwrap();
    assert_eq!(first, home.join("backups/2026-10-27_01-02-03_World.zip"));
    // The same second again: the next free name.
    let second = backup_at(&home, &w, at).unwrap();
    assert_eq!(
        second,
        home.join("backups/2026-10-27_01-02-03_World (1).zip")
    );
    let mut zip = zip::ZipArchive::new(fs::File::open(&first).unwrap()).unwrap();
    let mut entries: Vec<String> = zip
        .file_names()
        .map(|name| name.unwrap().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, ["World/level.dat", "World/region/r.0.0.mca"]);
    let mut region = Vec::new();
    zip.by_name("World/region/r.0.0.mca")
        .unwrap()
        .read_to_end(&mut region)
        .unwrap();
    assert_eq!(region, [7u8; 1000]);
    fs::remove_dir_all(&home).unwrap();
}

/// A dangling symlink at the first candidate name is occupied, not free:
/// the backup takes the next name and nothing is written through the link.
#[cfg(unix)]
#[test]
fn a_dangling_symlink_is_not_a_free_backup_name() {
    let home = scratch("backup-link");
    world(&home, "World", vec![("LevelName", name("World"))]);
    let w = find(&home, "World").unwrap();
    let at = chrono::Local
        .with_ymd_and_hms(2026, 10, 27, 1, 2, 3)
        .unwrap();
    let backups = home.join("backups");
    fs::create_dir_all(&backups).unwrap();
    let target = home.join("elsewhere.zip");
    std::os::unix::fs::symlink(&target, backups.join("2026-10-27_01-02-03_World.zip")).unwrap();
    let made = backup_at(&home, &w, at).unwrap();
    assert_eq!(made, backups.join("2026-10-27_01-02-03_World (1).zip"));
    assert!(made.is_file());
    assert!(!target.exists(), "nothing was written through the link");
    fs::remove_dir_all(&home).unwrap();
}

/// Java's `FileChannel.tryLock` is a record lock, which `flock` alone does not
/// see; on Linux the world lock takes both, so a Java instance's open world is
/// refused in both directions.
#[cfg(target_os = "linux")]
#[test]
fn a_world_java_holds_a_record_lock_on_is_not_locked() {
    use std::os::fd::AsRawFd;
    let home = scratch("java-lock");
    let path = home.join("saves/Java");
    fs::create_dir_all(&path).unwrap();
    let java = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.join(LOCK))
        .unwrap();
    let whole = libc::flock {
        l_type: libc::F_WRLCK as libc::c_short,
        l_whence: libc::SEEK_SET as libc::c_short,
        l_start: 0,
        l_len: 0,
        l_pid: 0,
    };
    let take = |file: &fs::File, kind: libc::c_int| {
        let lock = libc::flock {
            l_type: kind as libc::c_short,
            ..whole
        };
        // SAFETY: both handles are open for as long as the call.
        unsafe { libc::fcntl(file.as_raw_fd(), libc::F_OFD_SETLK, &lock) }
    };
    assert_eq!(take(&java, libc::F_WRLCK), 0, "java's lock is taken");
    let refused = lock_world(&path);
    assert!(refused.is_err(), "java's open world is not locked");
    assert!(lock_existing_world(&path).is_err());
    assert_eq!(take(&java, libc::F_UNLCK), 0);
    let importing = lock_existing_world(&path).unwrap().unwrap();
    assert_ne!(take(&java, libc::F_WRLCK), 0);
    drop(importing);
    let held = lock_world(&path).unwrap();
    let probe = fs::File::options()
        .write(true)
        .open(path.join(LOCK))
        .unwrap();
    assert_ne!(take(&probe, libc::F_WRLCK), 0, "java would be refused too");
    drop(held);
    drop(probe);
    drop(java);
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_copy_gets_the_next_free_name_in_its_folder_and_level_dat() {
    let home = scratch("copy");
    world(
        &home,
        "Base",
        vec![("LevelName", name("Base")), ("GameType", Tag::Int(1))],
    );
    let base = find(&home, "Base").unwrap();
    let copy1 = copy(&base).unwrap();
    assert_eq!(copy1.folder, "Base (1)");
    assert_eq!(copy1.name, "Base (1)");
    assert_eq!(copy1.mode, "Creative");
    assert!(!copy1.path.join(LOCK).exists());
    assert_eq!(
        fs::read(copy1.path.join("region/r.0.0.mca")).unwrap(),
        [7u8; 1000]
    );
    assert_eq!(copy(&base).unwrap().folder, "Base (2)");
    // The original is untouched.
    assert_eq!(find(&home, "Base").unwrap(), base);
    // A name that can't be a folder name is made safe.
    assert_eq!(free_name(&home, "a/b: c?", "", 0), "a_b_ c_");
    // A world whose folder isn't its name: the copy still gets a new name.
    world(&home, "f", vec![("LevelName", name("Named"))]);
    let named = copy(&find(&home, "f").unwrap()).unwrap();
    assert_eq!(
        (named.folder.as_str(), named.name.as_str()),
        ("Named (1)", "Named (1)")
    );
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_native_save_is_listed_and_copied_by_its_own_level_file() {
    let home = scratch("native-level");
    let dir = world(
        &home,
        "f",
        vec![("LevelName", name("Mine")), ("GameType", Tag::Int(1))],
    );
    let native = dir.join(horizon_platform::world::world_storage::NATIVE_LEVEL);
    fs::rename(dir.join("level.dat"), &native).unwrap();
    // The guard the game leaves in its place names no world.
    world(&home, "f", vec![("version", Tag::Int(0))]);
    let all = list(&home);
    assert_eq!((all[0].name.as_str(), all[0].mode), ("Mine", "Creative"));
    let copied = copy(&all[0]).unwrap();
    assert_eq!(copied.name, "Mine (1)");
    // The guard is copied as it is.
    assert_eq!(
        fs::read(copied.path.join("level.dat")).unwrap(),
        fs::read(dir.join("level.dat")).unwrap()
    );
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_world_with_only_level_dat_old_is_listed() {
    let home = scratch("only-old");
    let dir = world(&home, "f", vec![("LevelName", name("Mine"))]);
    fs::rename(dir.join("level.dat"), dir.join("level.dat_old")).unwrap();
    let all = list(&home);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].name, "Mine");
    assert!(backup(&home, &all[0]).unwrap().is_file());
    // A folder with neither is no world.
    fs::remove_file(dir.join("level.dat_old")).unwrap();
    assert!(list(&home).is_empty());
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn the_mods_a_world_was_saved_with_are_read_and_matched() {
    let home = scratch("saved-mods");
    let record = |id: &str| Tag::compound([("ModId", name(id)), ("ModVersion", name("1.0.0"))]);
    let dir = home.join("saves").join("Home");
    fs::create_dir_all(&dir).unwrap();
    let root = Tag::compound([
        ("Data", Tag::compound([("LevelName", name("Home"))])),
        (
            "fml",
            Tag::compound([("LoadingModList", Tag::List(vec![record("greeter")]))]),
        ),
        (
            "horizon",
            Tag::compound([("ContentModList", Tag::List(vec![record("bricks")]))]),
        ),
    ]);
    let bytes = nbt::write_named(
        &nbt::NamedTag {
            name: "".into(),
            tag: root,
        },
        Limits::default(),
    )
    .unwrap();
    fs::write(dir.join("level.dat"), bytes).unwrap();
    world(&home, "Plain", vec![("LevelName", name("Plain"))]);
    let all = list(&home);
    let home_world = all.iter().find(|w| w.folder == "Home").unwrap();
    assert_eq!(home_world.mods, ["greeter", "bricks"]);
    let plain = all.iter().find(|w| w.folder == "Plain").unwrap();
    assert!(plain.mods.is_empty());
    let at_stake = saved_with(&all, &["greeter".into(), "other".into()]);
    assert_eq!(at_stake.len(), 1);
    assert_eq!(at_stake[0].0.name, "Home");
    assert_eq!(at_stake[0].1, ["greeter"]);
    assert!(saved_with(&all, &["other".into()]).is_empty());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn mods_recorded_only_in_the_backup_level_file_are_listed() {
    fn record(id: &str) -> Tag {
        Tag::compound([("ModId", name(id)), ("ModVersion", name("1.0.0"))])
    }
    fn write_level(dir: &Path, file: &str, root: Tag) {
        let bytes = nbt::write_named(
            &nbt::NamedTag {
                name: "".into(),
                tag: root,
            },
            Limits::default(),
        )
        .unwrap();
        fs::write(dir.join(file), bytes).unwrap();
    }

    let home = scratch("backup-saved-mods");
    let dir = home.join("saves").join("Home");
    fs::create_dir_all(&dir).unwrap();
    write_level(
        &dir,
        "level.dat",
        Tag::compound([
            (
                "Data",
                Tag::compound([
                    ("LevelName", name("Current")),
                    ("GameType", Tag::Int(1)),
                    ("LastPlayed", Tag::Long(1_700_000_000_000)),
                    ("Version", Tag::compound([("Name", name("26.3"))])),
                ]),
            ),
            (
                "fml",
                Tag::compound([("LoadingModList", Tag::List(vec![record("greeter")]))]),
            ),
            (
                "horizon",
                Tag::compound([("ContentModList", Tag::List(vec![record("bricks")]))]),
            ),
        ]),
    );
    write_level(
        &dir,
        "level.dat_old",
        Tag::compound([
            (
                "Data",
                Tag::compound([
                    ("LevelName", name("Backup")),
                    ("GameType", Tag::Int(0)),
                    ("LastPlayed", Tag::Long(1_600_000_000_000)),
                    ("Version", Tag::compound([("Name", name("26.2"))])),
                ]),
            ),
            (
                "fml",
                Tag::compound([(
                    "LoadingModList",
                    Tag::List(vec![record("greeter"), record("vault")]),
                )]),
            ),
            (
                "horizon",
                Tag::compound([("ContentModList", Tag::List(vec![record("lantern")]))]),
            ),
        ]),
    );
    // A corrupt backup level file is ignored, not fatal to the scan.
    let broken = world(&home, "Broken", vec![("LevelName", name("Broken"))]);
    fs::write(broken.join("level.dat_old"), b"not nbt").unwrap();

    let all = list(&home);
    let current = all.iter().find(|w| w.folder == "Home").unwrap();
    assert_eq!(current.name, "Current");
    assert_eq!(current.mode, "Creative");
    assert_eq!(
        current.last_played,
        UNIX_EPOCH + Duration::from_millis(1_700_000_000_000)
    );
    assert_eq!(current.version.as_deref(), Some("26.3"));
    assert_eq!(current.mods, ["greeter", "bricks", "vault", "lantern"]);
    let broken = all.iter().find(|w| w.folder == "Broken").unwrap();
    assert_eq!(broken.name, "Broken");
    assert!(broken.mods.is_empty());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn update_checks_include_the_mods_in_native_level_metadata() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    crate::native_mods::tests::save_world(home, "Mine", "ores");
    let dir = home.join("saves").join("Mine");
    let native = dir.join(horizon_platform::world::world_storage::NATIVE_LEVEL);
    fs::rename(dir.join("level.dat"), &native).unwrap();
    world(
        home,
        "Mine",
        vec![
            ("version", Tag::Int(0)),
            (
                "Version",
                Tag::compound([("Series", name("horizon:native"))]),
            ),
        ],
    );
    let all = list_checked(home).unwrap();
    assert_eq!(all[0].mods, ["ores"]);
    fs::write(&native, b"damaged").unwrap();
    assert!(list_checked(home)
        .unwrap_err()
        .contains("level.horizon.dat"));
    // The guard is valid NBT but has no mod inventory of its own.
    fs::remove_file(&native).unwrap();
    assert!(for_update(home, &["ores".into()])
        .unwrap_err()
        .contains(&native.display().to_string()));
    assert_eq!(list(home).len(), 1);
    fs::rename(dir.join("level.dat"), dir.join("level.dat_old")).unwrap();
    assert!(list_checked(home).is_err());
    // An ordinary world with the same version number needs no native file.
    fs::remove_file(dir.join("level.dat_old")).unwrap();
    world(home, "Mine", vec![("version", Tag::Int(0))]);
    assert_eq!(list_checked(home).unwrap().len(), 1);
}

#[cfg(unix)]
#[test]
fn an_unreadable_save_entry_is_not_an_empty_inventory() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let world = world(home, "Mine", vec![]);
    let missing = home.join("missing");
    let link = home.join("saves/Other");
    std::os::unix::fs::symlink(&missing, &link).unwrap();
    assert!(list_checked(home).unwrap_err().contains("Other"));
    assert_eq!(list(home).len(), 1);
    fs::remove_file(link).unwrap();
    std::os::unix::fs::symlink(missing, world.join("level.dat_old")).unwrap();
    assert!(list_checked(home).unwrap_err().contains("level.dat_old"));
}

#[test]
fn a_gzip_level_with_a_corrupt_trailer_falls_back_to_stored_bytes() {
    let home = scratch("bad-gzip-trailer");
    let dir = world(&home, "World", vec![("LevelName", name("World"))]);
    let file = dir.join("level.dat");
    let mut stored = fs::read(&file).unwrap();
    let crc = stored.len() - 8;
    stored[crc] ^= 1;
    fs::write(&file, &stored).unwrap();
    assert_eq!(level_bytes(&file).unwrap(), stored);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn a_level_dat_over_the_cap_is_not_read() {
    let home = scratch("huge-level");
    let path = home.join("level.dat");
    fs::File::create(&path)
        .unwrap()
        .set_len(crate::instances::MAX_LEVEL_DAT + 1)
        .unwrap();
    assert!(level_dat(&path).is_none());
    fs::remove_dir_all(home).unwrap();
}
