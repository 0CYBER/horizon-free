use super::*;
use std::io::Write;

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "horizon-launcher-datapacks-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn zip_file(path: &Path, files: &[(&str, &str)]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, text) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

const META: &str = r#"{"pack":{"pack_format":88,"description":"More trades"}}"#;

#[test]
fn lists_adds_and_removes_as_the_game_reads_them() {
    let root = scratch("all");
    let world = root.join("saves/My World");
    zip_file(
        &world.join("datapacks/Trades.zip"),
        &[
            ("pack.mcmeta", META),
            ("data/t/function/a.mcfunction", "say hi"),
        ],
    );
    fs::create_dir_all(world.join("datapacks/folder pack")).unwrap();
    fs::write(
        world.join("datapacks/folder pack/pack.mcmeta"),
        r#"{"pack":{"description":{"text":"Mine"}}}"#,
    )
    .unwrap();
    fs::write(world.join("datapacks/readme.txt"), "").unwrap();
    fs::write(
        world.join("datapacks.json"),
        r#"{"enabled":[],"disabled":["file/folder pack","file/Gone.zip"]}"#,
    )
    .unwrap();
    let packs = list(&world);
    let seen: Vec<(&str, &str, bool)> = packs
        .iter()
        .map(|p| (p.file.as_str(), p.description.as_str(), p.enabled))
        .collect();
    assert_eq!(
        seen,
        [
            ("folder pack", "Mine", false),
            ("Trades.zip", "More trades", true)
        ]
    );

    let drops = root.join("drops");
    zip_file(
        &drops.join("Gone.zip"),
        &[("pack.mcmeta", META), ("data/g/tags/x.json", "{}")],
    );
    zip_file(
        &drops.join("Trades.zip"),
        &[("pack.mcmeta", META), ("data/t/function/b.mcfunction", "")],
    );
    zip_file(
        &drops.join("Textures.zip"),
        &[
            ("pack.mcmeta", META),
            ("assets/minecraft/textures/a.png", ""),
        ],
    );
    // A pack disabled before it was taken out comes back on.
    let gone = add(&world, &drops.join("Gone.zip")).unwrap();
    assert!(gone.enabled);
    assert!(!fs::read_to_string(world.join("datapacks.json"))
        .unwrap()
        .contains("Gone.zip"));
    assert_eq!(
        add(&world, &drops.join("Trades.zip")).unwrap().file,
        "Trades (2).zip"
    );
    let refused = add(&world, &drops.join("Textures.zip")).unwrap_err();
    assert!(refused.contains("resource pack"), "{refused}");

    let folder = find(&world, "folder pack").unwrap();
    let trash = root.join("trash");
    std::env::set_var(crate::desktop_seams::TRASH_ENV, &trash);
    // A world that can't be locked keeps its pack: no folder opens as a lock file.
    let lock = world.join("session.lock");
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    remove(&world, &folder).unwrap_err();
    assert!(folder.path.is_dir());
    fs::remove_dir(&lock).unwrap();
    remove(&world, &folder).unwrap();
    std::env::remove_var(crate::desktop_seams::TRASH_ENV);
    assert!(trash.join("folder pack/pack.mcmeta").is_file());
    assert!(!fs::read_to_string(world.join("datapacks.json"))
        .unwrap()
        .contains("folder pack"));
    assert_eq!(find(&world, "Trades").unwrap().file, "Trades.zip");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_new_zip_pack_uses_the_games_lowercase_extension() {
    let root = scratch("zip-suffix");
    let world = root.join("saves/My World");
    let existing = world.join("datapacks/Legacy.ZIP");
    zip_file(
        &existing,
        &[
            ("pack.mcmeta", META),
            ("data/t/function/legacy.mcfunction", "say old"),
        ],
    );
    let existing_bytes = fs::read(&existing).unwrap();
    let folder = world.join("datapacks/Folder.zip");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("pack.mcmeta"), META).unwrap();
    fs::write(
        world.join("datapacks.json"),
        r#"{"enabled":[],"disabled":["file/Trades.zip","file/Legacy.ZIP","file/Folder.zip"]}"#,
    )
    .unwrap();

    for (name, expected) in [
        ("Trades.ZIP", "Trades.zip"),
        ("Mixed.ZiP", "Mixed.zip"),
        ("Keep.zip", "Keep.zip"),
        ("Торговля.Zip", "Торговля.zip"),
        (".ZIP", ".zip"),
        ("Folder.ZIP", "Folder (2).zip"),
    ] {
        let zip = root.join("drops").join(name);
        zip_file(
            &zip,
            &[
                ("pack.mcmeta", META),
                ("data/t/function/new.mcfunction", "say new"),
            ],
        );
        let bytes = fs::read(&zip).unwrap();
        let added = add(&world, &zip).unwrap();
        assert_eq!((added.file.as_str(), added.enabled), (expected, true));
        assert_eq!(fs::read(&added.path).unwrap(), bytes);
        assert_eq!(fs::read(&zip).unwrap(), bytes);
    }
    let second = add(&world, &root.join("drops/Trades.ZIP")).unwrap();
    assert_eq!(
        (second.file.as_str(), second.enabled),
        ("Trades (2).zip", true)
    );
    assert_eq!(fs::read(&existing).unwrap(), existing_bytes);
    assert_eq!(
        fs::read_to_string(folder.join("pack.mcmeta")).unwrap(),
        META
    );
    let listed = list(&world);
    for name in ["Legacy.ZIP", "Folder.zip"] {
        assert!(listed.iter().any(|pack| pack.file == name && !pack.enabled));
    }
    let disabled = json_disabled(&world).unwrap();
    assert_eq!(disabled, ["file/Legacy.ZIP", "file/Folder.zip"]);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_zip_suffix_normalized_in_an_open_world_does_not_reuse_a_disabled_name() {
    let root = scratch("zip-suffix-open");
    let world = root.join("saves/My World");
    fs::create_dir_all(&world).unwrap();
    let saved = r#"{"enabled":[],"disabled":["file/Gone.zip"]}"#;
    fs::write(world.join("datapacks.json"), saved).unwrap();
    let zip = root.join("Gone.ZIP");
    zip_file(&zip, &[("pack.mcmeta", META), ("data/g/tags/x.json", "{}")]);
    let open = worlds::lock_world(&world).unwrap();
    let added = add(&world, &zip).unwrap();
    drop(open);
    assert_eq!((added.file.as_str(), added.enabled), ("Gone (2).zip", true));
    assert_eq!(
        fs::read_to_string(world.join("datapacks.json")).unwrap(),
        saved
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn concurrent_normalized_zip_adds_keep_each_archive() {
    let root = tempfile::tempdir().unwrap();
    let world = root.path().join("world");
    let dir = world.join("datapacks");
    fs::create_dir_all(&dir).unwrap();
    let existing = dir.join("Trade (3).zip");
    zip_file(
        &existing,
        &[
            ("pack.mcmeta", META),
            ("data/t/function/kept.mcfunction", "say kept"),
        ],
    );
    let existing_bytes = fs::read(&existing).unwrap();
    let saved = r#"{"enabled":[],"disabled":["file/Trade (2).zip"]}"#;
    fs::write(world.join("datapacks.json"), saved).unwrap();
    let sources: Vec<_> = (0..8)
        .map(|i| {
            // The input directories differ, but both suffix cases normalize
            // to the same target even on a case-sensitive filesystem.
            let name = if i % 2 == 0 { "Trade.ZIP" } else { "Trade.zip" };
            let source = root.path().join(i.to_string()).join(name);
            let command = format!("say pack-{i}");
            zip_file(
                &source,
                &[
                    ("pack.mcmeta", META),
                    ("data/t/function/a.mcfunction", &command),
                ],
            );
            source
        })
        .collect();
    let original: Vec<_> = sources.iter().map(|p| fs::read(p).unwrap()).collect();
    let open = worlds::lock_world(&world).unwrap();
    let start = std::sync::Barrier::new(sources.len());
    let results = std::thread::scope(|scope| {
        let workers: Vec<_> = sources
            .iter()
            .map(|source| {
                let (world, start) = (&world, &start);
                scope.spawn(move || {
                    start.wait();
                    add(world, source)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    drop(open);

    let mut names = std::collections::BTreeSet::new();
    for ((result, source), bytes) in results.into_iter().zip(&sources).zip(original) {
        let pack = result.unwrap();
        assert!(pack.enabled);
        assert!(
            names.insert(pack.file.clone()),
            "duplicate destination: {}",
            pack.file
        );
        assert_eq!(fs::read(&pack.path).unwrap(), bytes);
        assert_eq!(fs::read(source).unwrap(), bytes);
    }
    assert_eq!(names.len(), sources.len());
    assert!(names.contains("Trade.zip"));
    assert!(!names.contains("Trade (2).zip") && !names.contains("Trade (3).zip"));
    assert_eq!(fs::read(&existing).unwrap(), existing_bytes);
    assert_eq!(
        fs::read_to_string(world.join("datapacks.json")).unwrap(),
        saved
    );
}

#[test]
fn concurrent_failed_readonly_zip_add_leaves_successful_import_alone() {
    let root = tempfile::tempdir().unwrap();
    let world = root.path().join("world");
    let dir = world.join("datapacks");
    fs::create_dir_all(&dir).unwrap();
    let kept = dir.join("Kept.zip");
    zip_file(
        &kept,
        &[
            ("pack.mcmeta", META),
            ("data/t/function/a.mcfunction", "say kept"),
        ],
    );
    let kept_bytes = fs::read(&kept).unwrap();
    let good = root.path().join("good/Trade.ZIP");
    let bad = root.path().join("bad/Trade.zip");
    zip_file(
        &good,
        &[
            ("pack.mcmeta", META),
            ("data/t/function/a.mcfunction", "say good"),
        ],
    );
    // check() admits a real ZIP with metadata/data entries, but list() rejects the malformed JSON.
    zip_file(
        &bad,
        &[
            ("pack.mcmeta", "{"),
            ("data/t/function/a.mcfunction", "say bad"),
        ],
    );
    let good_bytes = fs::read(&good).unwrap();
    let bad_bytes = fs::read(&bad).unwrap();
    let good_permissions = fs::metadata(&good).unwrap().permissions();
    let bad_permissions = fs::metadata(&bad).unwrap().permissions();
    for (source, permissions) in [(&good, &good_permissions), (&bad, &bad_permissions)] {
        let mut read_only = permissions.clone();
        read_only.set_readonly(true);
        fs::set_permissions(source, read_only).unwrap();
    }
    let open = worlds::lock_world(&world).unwrap();
    let start = std::sync::Barrier::new(2);
    let (added, failed) = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            start.wait();
            add(&world, &good)
        });
        let b = scope.spawn(|| {
            start.wait();
            add(&world, &bad)
        });
        (a.join().unwrap(), b.join().unwrap())
    });
    drop(open);
    assert!(fs::metadata(&good).unwrap().permissions().readonly());
    assert!(fs::metadata(&bad).unwrap().permissions().readonly());
    fs::set_permissions(&good, good_permissions.clone()).unwrap();
    fs::set_permissions(&bad, bad_permissions).unwrap();

    let pack = added.unwrap();
    let read_only = fs::metadata(&pack.path).unwrap().permissions().readonly();
    fs::set_permissions(&pack.path, good_permissions).unwrap();
    assert!(read_only);
    assert!(failed.is_err());
    assert!(pack.enabled);
    assert_eq!(fs::read(&pack.path).unwrap(), good_bytes);
    assert_eq!(fs::read(&good).unwrap(), good_bytes);
    assert_eq!(fs::read(&bad).unwrap(), bad_bytes);
    assert_eq!(fs::read(&kept).unwrap(), kept_bytes);
    let files: std::collections::BTreeSet<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files, [kept, pack.path].into_iter().collect());
}

#[cfg(unix)]
#[test]
fn datapack_add_preserves_permissions_under_a_restrictive_umask() {
    use std::os::unix::fs::PermissionsExt;
    const CHILD: &str = "HORIZON_TEST_DATAPACK_ADD_UMASK";
    // umask is process-wide. Only this test runs in the child.
    if let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) {
        let source = root.join("Trade.ZIP");
        let previous = unsafe { libc::umask(0o666) };
        let added = add(&root.join("world"), &source);
        unsafe { libc::umask(previous) };
        let pack = added.unwrap();
        assert_eq!(pack.file, "Trade.zip");
        assert_eq!(fs::read(&pack.path).unwrap(), fs::read(&source).unwrap());
        assert_eq!(
            fs::metadata(&pack.path).unwrap().permissions().mode() & 0o777,
            0o644
        );
        return;
    }
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("SKIP datapack_add_preserves_permissions_under_a_restrictive_umask: root bypasses mode bits");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("Trade.ZIP");
    zip_file(
        &source,
        &[
            ("pack.mcmeta", META),
            ("data/t/function/a.mcfunction", "say trade"),
        ],
    );
    fs::set_permissions(&source, fs::Permissions::from_mode(0o644)).unwrap();
    let world = root.path().join("world");
    fs::create_dir_all(world.join("datapacks")).unwrap();
    // Pre-create the lock with normal permissions so the test isolates the pack file's umask.
    drop(worlds::lock_world(&world).unwrap());
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--include-ignored",
            "--exact",
            "datapacks::tests::datapack_add_preserves_permissions_under_a_restrictive_umask",
        ])
        .env(CHILD, root.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn a_normalized_zip_name_does_not_copy_through_a_dangling_link() {
    let root = scratch("zip-suffix-link");
    let world = root.join("saves/My World");
    let dir = world.join("datapacks");
    fs::create_dir_all(&dir).unwrap();
    let target = root.join("missing");
    let link = dir.join("Link.zip");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let zip = root.join("Link.ZIP");
    zip_file(
        &zip,
        &[
            ("pack.mcmeta", META),
            ("data/t/function/hello.mcfunction", "say hi"),
        ],
    );
    let bytes = fs::read(&zip).unwrap();

    let added = add(&world, &zip).unwrap();
    assert_eq!((added.file.as_str(), added.enabled), ("Link (2).zip", true));
    assert_eq!(fs::read_link(&link).unwrap(), target);
    assert!(!target.exists());
    assert_eq!(fs::read(&zip).unwrap(), bytes);
    assert_eq!(fs::read(&added.path).unwrap(), bytes);
    fs::remove_dir_all(&root).unwrap();
}

/// The game keeps the lists of a world it has open, so a name they have turned off stays off.
#[test]
fn a_pack_added_to_an_open_world_takes_no_name_that_is_off() {
    let root = scratch("open");
    let world = root.join("saves/My World");
    fs::create_dir_all(&world).unwrap();
    let saved = r#"{"enabled":[],"disabled":["file/Gone.zip"]}"#;
    fs::write(world.join("datapacks.json"), saved).unwrap();
    let zip = root.join("Gone.zip");
    zip_file(&zip, &[("pack.mcmeta", META), ("data/g/tags/x.json", "{}")]);
    let open = worlds::lock_world(&world).unwrap();
    let added = add(&world, &zip).unwrap();
    drop(open);
    assert_eq!((added.file.as_str(), added.enabled), ("Gone (2).zip", true));
    let kept = fs::read_to_string(world.join("datapacks.json")).unwrap();
    assert_eq!(kept, saved);
    fs::remove_dir_all(&root).unwrap();
}

/// When the selection lists cannot be written, the add fails and the pack it
/// copied is taken back out: the game must not turn on a pack whose add was
/// reported as failed.
#[cfg(unix)]
#[test]
fn a_failed_add_takes_the_pack_back_out() {
    use std::os::unix::fs::PermissionsExt;
    // Root ignores the read-only mode below, so the write would succeed and
    // this case would test nothing (pattern as in data_location tests).
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    if unsafe { geteuid() } == 0 {
        eprintln!(
            "SKIP a_failed_add_takes_the_pack_back_out: root bypasses chmod;              run as an unprivileged user"
        );
        return;
    }
    let root = scratch("add-cleanup");
    let world = root.join("saves/My World");
    zip_file(
        &world.join("datapacks/Kept.zip"),
        &[
            ("pack.mcmeta", META),
            ("data/k/function/a.mcfunction", "say hi"),
        ],
    );
    fs::write(
        world.join("datapacks.json"),
        r#"{"enabled":[],"disabled":["file/Gone.zip"]}"#,
    )
    .unwrap();
    let drops = root.join("drops");
    zip_file(
        &drops.join("Gone.zip"),
        &[
            ("pack.mcmeta", META),
            ("data/g/function/a.mcfunction", "say hi"),
        ],
    );
    fs::write(world.join("session.lock"), "").unwrap();
    fs::set_permissions(&world, fs::Permissions::from_mode(0o555)).unwrap();
    let result = add(&world, &drops.join("Gone.zip"));
    fs::set_permissions(&world, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        result.is_err(),
        "the selection cannot be written: {result:?}"
    );
    assert!(
        !world.join("datapacks/Gone.zip").exists(),
        "the copied pack is gone again"
    );
    assert!(world.join("datapacks/Kept.zip").is_file(), "others stay");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_pack_disabled_in_level_dat_lists_as_off_and_forget_clears_it() {
    use horizon_platform::world::nbt::{Limits, NamedTag, Tag};
    let root = scratch("level-dat");
    let world = root.join("saves/My World");
    fs::create_dir_all(world.join("datapacks/folder pack")).unwrap();
    fs::write(
        world.join("datapacks/folder pack/pack.mcmeta"),
        r#"{"pack":{"description":"Mine"}}"#,
    )
    .unwrap();
    // No `datapacks.json`: the selection is level.dat's `DataPacks`, as a world
    // the migrated game (or vanilla) saved it.
    let ids = |ids: &[&str]| Tag::List(ids.iter().map(|id| Tag::String((*id).into())).collect());
    let root_tag = Tag::compound([(
        "Data",
        Tag::compound([(
            "DataPacks",
            Tag::compound([
                ("Enabled", ids(&["vanilla"])),
                ("Disabled", ids(&["file/folder pack"])),
            ]),
        )]),
    )]);
    let bytes = nbt::write_named(
        &NamedTag {
            name: "".into(),
            tag: root_tag,
        },
        Limits::default(),
    )
    .unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&bytes).unwrap();
    let saved = gz.finish().unwrap();
    fs::write(world.join("level.dat"), &saved).unwrap();
    assert!(!list(&world)[0].enabled);
    // An open world's level.dat is the game's to write.
    let forget = || forget(&world, "folder pack", worlds::try_lock_world(&world)?);
    let open = worlds::lock_world(&world).unwrap();
    forget().unwrap();
    assert_eq!(fs::read(world.join("level.dat")).unwrap(), saved);
    drop(open);
    // Whoever has the old file open still reads all of it: it is replaced, never emptied.
    #[cfg(unix)]
    let mut before = fs::File::open(world.join("level.dat")).unwrap();
    forget().unwrap();
    assert!(list(&world)[0].enabled);
    #[cfg(unix)]
    {
        let mut read = Vec::new();
        before.read_to_end(&mut read).unwrap();
        assert_eq!(read, saved);
    }
    assert!(!world.join("datapacks.json").exists());
    fs::remove_dir_all(&root).unwrap();
}

/// The selection is read from, and written back to, the level file the world list shows.
#[test]
fn a_world_with_another_level_file_keeps_its_selection_there() {
    for level in ["level.dat_old", "level.horizon.dat"] {
        let root = scratch(level);
        let world = root.join("world");
        fs::create_dir_all(world.join("datapacks/off")).unwrap();
        fs::write(
            world.join("datapacks/off/pack.mcmeta"),
            r#"{"pack":{"pack_format":84,"description":"Off"}}"#,
        )
        .unwrap();
        let ids = Tag::List(vec![Tag::String("file/off".into())]);
        let data = Tag::compound([("DataPacks", Tag::compound([("Disabled", ids)]))]);
        worlds::write_level_dat(&world.join(level), Tag::compound([("Data", data)])).unwrap();
        assert!(!list(&world)[0].enabled, "{level}");
        forget(&world, "off", worlds::try_lock_world(&world).unwrap()).unwrap();
        assert!(list(&world)[0].enabled, "{level}");
        assert!(!world.join("level.dat").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn coverage_says_what_runs() {
    let root = scratch("coverage");
    let file = root.join("p.zip");
    zip_file(
        &file,
        &[
            ("pack.mcmeta", META),
            ("data/a/function/x.mcfunction", ""),
            ("data/a/predicate/p.json", "{}"),
            ("data/a/item_modifier/m.json", "{}"),
            ("data/a/tags/item/i.json", "{}"),
            ("data/a/loot_table/l.json", "{}"),
            ("data/a/loot_table/k.json", "{}"),
            ("data/a/worldgen/biome/b.json", "{}"),
            ("data/a/worldgen/world_preset/w.json", "{}"),
            ("assets/a/lang/en_us.json", "{}"),
        ],
    );
    let c = coverage(&file).unwrap();
    assert_eq!(
        c.summary(),
        "Runs its 1 function, 1 item tag, 1 item modifier, 2 loot tables, 1 predicate, 1 \
         worldgen. Not read yet: 1 worldgen world preset."
    );
    // A pack for 1.20 or older: its folders are plural already.
    let old = Coverage {
        read: Vec::new(),
        unread: vec![
            ("functions".into(), 3),
            ("loot_tables".into(), 1),
            ("blocks tag".into(), 1),
            ("status".into(), 1),
        ],
    };
    assert_eq!(
        old.summary(),
        "Nothing in it runs in Horizon yet. Not read yet: 3 functions, 1 loot table, 1 \
         block tag, 1 status."
    );
    let many = Coverage {
        read: Vec::new(),
        unread: (1..=8).map(|n| (format!("kind{n}"), n)).collect(),
    };
    assert_eq!(
        many.not_read(),
        "8 kind8s, 7 kind7s, 6 kind6s, 5 kind5s, 4 kind4s, 3 kind3s and 2 other kinds"
    );
    fs::remove_dir_all(&root).unwrap();
}
