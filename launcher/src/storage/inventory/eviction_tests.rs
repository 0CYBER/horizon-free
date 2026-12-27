use super::*;
#[test]
fn first_seen_stamp_ages_without_being_refreshed_by_inventory() {
    let home = crate::storage::tests::Home::new();
    home.seed("rust/old/payload");
    let root = Root::open(&home.0).unwrap();
    let entry = Entry::fixed(&root, Path::new("rust/old"), Category::RustCompiler).unwrap();
    let used = entry.last_used().unwrap().unwrap();
    assert_eq!(entry.last_used().unwrap(), Some(used));
    let units = [policy::Unit {
        bytes: 100,
        eligible: true,
        last_used: Some(used),
        tier: policy::Tier::Expiring,
    }];
    assert!(policy::select(&units, None, used).is_empty());
    assert_eq!(
        policy::select(
            &units,
            None,
            used + std::time::Duration::from_secs(7 * 86400)
        ),
        [0]
    );
}

#[test]
fn revision_names_are_parsed_not_searched() {
    let home = crate::storage::tests::Home::new();
    let root = Root::open(&home.0).unwrap();
    let sha = "0123456789abcdef0123456789abcdef01234567";
    for (path, expected) in [
        (format!("native/source/{sha}"), Some(sha)),
        (format!("native/source/not-{sha}"), None),
        (format!("native/tools/{}", &sha[..12]), Some(&sha[..12])),
        (
            format!("native/prebuilt/{sha}-horizon-prebuilt-v3-x86_64-unknown-linux-gnu"),
            Some(sha),
        ),
        (
            format!("native/prebuilt/{sha}-horizon-prebuilt-v3-x86_64-unknown-linux-gnu-server"),
            Some(sha),
        ),
        (
            format!("native/prebuilt/{sha}-horizon-prebuilt-v4-x86_64-unknown-linux-gnu"),
            Some(sha),
        ),
        (
            format!("native/prebuilt/{sha}-horizon-prebuilt-v4-x86_64-unknown-linux-gnu-server"),
            Some(sha),
        ),
        (
            format!("native/prebuilt/{sha}-horizon-prebuilt-v3-unknown-target"),
            None,
        ),
        (
            format!("native/prebuilt/{sha}-horizon-prebuilt-v4-unknown-target"),
            None,
        ),
        (
            format!("native/prebuilt/{sha}-horizon-prebuilt-v30-x86_64-unknown-linux-gnu"),
            None,
        ),
        (
            format!(
                "native/prebuilt/{sha}-horizon-prebuilt-v4-x86_64-unknown-linux-gnu-server-server"
            ),
            None,
        ),
        (
            format!("native/prebuilt/{sha}-horizon-prebuilt-v4-x86_64-unknown-linux-gnu.tar.gz"),
            None,
        ),
        (
            format!("native/prebuilt/not-{sha}-horizon-prebuilt-v4-x86_64-unknown-linux-gnu"),
            None,
        ),
        // A build's SDK slices, and a developer install's laid-out game.
        (
            format!("native/prebuilt/{sha}-x86_64-unknown-linux-gnu"),
            Some(sha),
        ),
        (
            format!("native/prebuilt/{sha}-x86_64-unknown-linux-gnu-server"),
            Some(sha),
        ),
        (
            format!("native/prebuilt/{sha}-x86_64-unknown-linux-gnu.developer"),
            Some(sha),
        ),
        (format!("native/prebuilt/{sha}-unknown-target"), None),
        (
            format!("native/prebuilt/{sha}-x86_64-unknown-linux-gnu.partial"),
            None,
        ),
        (
            format!("native/internals-sync/catalog-{sha}-x86_64-unknown-linux-gnu"),
            Some(sha),
        ),
        (format!("native/internals-sync/garbage-{sha}"), None),
    ] {
        assert_eq!(
            Entry::fixed(&root, Path::new(&path), Category::BuildFiles)
                .unwrap()
                .revision(),
            expected
        );
    }
    // What an interrupted unpack or download left is known as such, and nothing else is.
    for (path, leftover) in [
        (format!("native/prebuilt/.{sha}-horizon-prebuilt-v6-x86_64-unknown-linux-gnu.tar.gz.partial"), true),
        (format!("native/prebuilt/{sha}-x86_64-unknown-linux-gnu.lock"), true),
        ("native/prebuilt/runtime-x86_64-unknown-linux-gnu.tar.xz.download".to_owned(), true),
        (format!("native/prebuilt/{sha}-x86_64-unknown-linux-gnu"), false),
        (format!("native/source/{sha}.partial"), false),
    ] {
        let entry = Entry::fixed(&root, Path::new(&path), Category::BuildFiles).unwrap();
        assert_eq!(entry.leftover(), leftover, "{path}");
    }
}
/// #17911: one link the game made in a game folder's cache refused the whole report.
#[test]
fn a_game_cache_with_a_link_is_reported() {
    let home = crate::storage::tests::Home::new();
    let outside = crate::storage::tests::Home::new();
    let atlas = outside.seed("version/textures/atlas.png");
    home.seed("instance/.horizon-cache/resourcepacks/0123456789abcdef/pack.json");
    crate::storage::tests::link_dir(
        atlas.parent().unwrap(),
        &home
            .0
            .join("instance/.horizon-cache/resourcepacks/0123456789abcdef/textures"),
    );
    let storage = Storage::at(&home.0).unwrap();
    let root = Root::open(&home.0).unwrap();
    let cache = |links: Links| {
        let relative = Path::new("instance/.horizon-cache");
        let mut entry = Entry::fixed(&root, relative, Category::OtherCaches).unwrap();
        entry.links = links;
        vec![entry]
    };

    assert!(matches!(
        storage.apply(cache(Links::Refused), None, false),
        Err(Error::Unsafe(_))
    ));
    let report = storage.apply(cache(Links::GameMade), None, false).unwrap();
    let row = report
        .rows
        .iter()
        .find(|row| row.category == Category::OtherCaches)
        .unwrap();
    assert!(row.bytes > 0);
    assert!(atlas.exists());
}

/// The installs' lock files are no game build to clear; a version left without its
/// completion mark is.
#[test]
fn the_version_locks_are_not_a_spare_build() {
    // The version folders are the process's: run in a launcher home of its own.
    if std::env::var_os("HORIZON_TEST_VERSION_LOCKS").is_none() {
        let root = tempfile::tempdir().unwrap();
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "storage::inventory::eviction_tests::the_version_locks_are_not_a_spare_build",
            ])
            .env("HORIZON_TEST_VERSION_LOCKS", "1")
            .env("HORIZON_LAUNCHER_HOME", root.path().join("launcher"))
            .env("HORIZON_HOME", root.path().join("game"))
            .env(
                "HORIZON_LAUNCHER_LOCATION_FILE",
                root.path().join("location.json")
            )
            .status()
            .unwrap()
            .success());
        return;
    }
    let tag = "v2026.12.01";
    let _lock = backend::version_lock(tag, false).unwrap();
    fs::create_dir_all(backend::version_dir(tag)).unwrap();
    let versions = backend::version_dir(tag)
        .parent()
        .unwrap()
        .canonicalize()
        .unwrap();
    let listed: Vec<_> = Storage::open()
        .unwrap()
        .entries()
        .unwrap()
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    assert!(listed.contains(&versions.join(tag)), "{listed:?}");
    assert!(!listed.contains(&versions.join(".locks")), "{listed:?}");
}

/// #18166: a leftover beside a game's cache may hold the links the game made in that cache. It
/// takes that cache's rule, so the report counts it instead of refusing it, and never follows
/// the link. A leftover beside the launcher's own caches stays strict.
#[test]
fn a_leftover_beside_a_game_cache_takes_its_links() {
    let home = crate::storage::tests::Home::new();
    let outside = crate::storage::tests::Home::new();
    let atlas = outside.seed("version/textures/atlas.png");
    home.seed("instance/.horizon-cache/pack.json");
    let pack = home.seed("instance/.trash-1/resourcepacks/0123456789abcdef/pack.json");
    crate::storage::tests::link_dir(atlas.parent().unwrap(), &pack.with_file_name("textures"));
    home.seed("launcher/cache/payload");
    home.seed("launcher/.trash-2/payload");
    let storage = Storage::at(&home.0).unwrap();
    let root = Root::open(&home.0).unwrap();
    let cache = |relative: &str, links: Links| {
        let mut entry = Entry::fixed(&root, Path::new(relative), Category::OtherCaches).unwrap();
        entry.links = links;
        entry
    };
    let leftover = |name: &str| {
        let entries = [
            cache("instance/.horizon-cache", Links::GameMade),
            cache("launcher/cache", Links::Refused),
        ];
        let found = leftovers(&entries, &[]).unwrap();
        found
            .into_iter()
            .filter(|entry| entry.path.ends_with(name))
            .collect::<Vec<_>>()
    };

    assert_eq!(leftover(".trash-1")[0].links, Links::GameMade);
    assert_eq!(leftover(".trash-2")[0].links, Links::Refused);
    // The strict rule refuses it, as it did for every leftover.
    let mut strict = leftover(".trash-1");
    strict[0].links = Links::Refused;
    assert!(matches!(
        storage.apply(strict, None, false),
        Err(Error::Unsafe(_))
    ));
    let report = storage.apply(leftover(".trash-1"), None, false).unwrap();
    let row = report
        .rows
        .iter()
        .find(|row| row.category == Category::OtherCaches)
        .unwrap();
    assert!(row.bytes > 0);
    assert!(atlas.exists());
}

/// An expired `.trash-*` beside prebuilt games is listed under two categories: clearing one
/// listing leaves neither counting its bytes, and the folders it doesn't share are not
/// walked again.
#[test]
fn a_cleared_unit_leaves_no_bytes_in_its_other_listings() {
    let home = crate::storage::tests::Home::new();
    home.seed("native/prebuilt/.trash-1/payload");
    home.seed("native/prebuilt/kept/payload");
    let root = Root::open(&home.0).unwrap();
    let trash = Path::new("native/prebuilt/.trash-1");
    let entries = vec![
        Entry::fixed(&root, trash, Category::PrebuiltGames).unwrap(),
        Entry::fixed(
            &root,
            Path::new("native/prebuilt/kept"),
            Category::PrebuiltGames,
        )
        .unwrap(),
        Entry::fixed(&root, trash, Category::OtherCaches).unwrap(),
    ];
    let mut surveyed: Vec<_> = entries
        .iter()
        .map(Entry::survey)
        .collect::<Result<_, _>>()
        .unwrap();
    let kept = sum_new(&surveyed[1], &mut HashSet::new());
    assert!(allocated_of(&entries, &surveyed, Category::OtherCaches) > 0);
    fs::remove_dir_all(&entries[2].path).unwrap();
    crate::storage::SURVEYS.with(|s| s.borrow_mut().clear());
    resurvey_all(&entries, &mut surveyed, &[2]).unwrap();
    let walked = crate::storage::SURVEYS.with(|s| s.borrow().clone());
    assert_eq!(walked, [entries[0].path.clone(), entries[2].path.clone()]);
    assert_eq!(allocated_of(&entries, &surveyed, Category::OtherCaches), 0);
    assert_eq!(
        allocated_of(&entries, &surveyed, Category::PrebuiltGames),
        kept
    );
}

/// #19481: a count walks each unit once; a unit it can't clear takes its kept size from the
/// same walk.
#[test]
fn a_count_walks_each_unit_once() {
    let home = crate::storage::tests::Home::new();
    let revision = "0123456789abcdef0123456789abcdef01234567";
    home.seed(&format!("native/source/{revision}/lib.rs"));
    home.seed("rust/toolchain/bin/rustc");
    let storage = Storage::at(&home.0).unwrap();
    crate::storage::SURVEYS.with(|s| s.borrow_mut().clear());
    let report = storage.report(None, false).unwrap();
    let walked = crate::storage::SURVEYS.with(|s| s.borrow().clone());
    let mut once = walked.clone();
    once.sort();
    once.dedup();
    assert_eq!(walked.len(), once.len(), "{walked:?}");
    assert!(walked.contains(&home.0.join("native/source").join(revision)));
    // Outside the launcher's data folder, nothing can prove the source unused: it is kept.
    let row = report
        .rows
        .iter()
        .find(|row| row.category == Category::BuildFiles)
        .unwrap();
    assert!(row.bytes >= 8192);
    assert_eq!(
        row.kept.iter().map(|kept| kept.bytes).sum::<u64>(),
        row.bytes
    );
}

/// #19481: a count walks the Cargo target once, through the inventory, not again to check
/// its locks.
#[test]
fn a_count_walks_the_cargo_target_once() {
    let home = crate::storage::tests::Home::new();
    home.seed("native/target/release/.cargo-lock");
    home.seed("native/target/release/deps/libgame.rlib");
    let storage = Storage::at(&home.0).unwrap();
    crate::native_cache::SIZED.with(|s| s.borrow_mut().clear());
    crate::storage::SURVEYS.with(|s| s.borrow_mut().clear());
    storage.report(None, false).unwrap();
    let sized = crate::native_cache::SIZED.with(|s| s.borrow().clone());
    assert!(sized.is_empty(), "{sized:?}");
    let target = home.0.join("native/target");
    let walked: Vec<_> = crate::storage::SURVEYS
        .with(|s| s.borrow().clone())
        .into_iter()
        .filter(|path| path.starts_with(&target))
        .collect();
    assert_eq!(walked, [target.join("release")]);
}

/// #16702: the Cargo home a build folder on FAT32 or exFAT keeps in local app data is in the
/// Rust compiler row, counted and cleared with the build folder's own; also once the data is
/// back on a drive that takes Cargo's file times, as this test's build folder is.
#[test]
fn the_moved_cargo_home_is_counted_and_cleared_with_the_rust_compiler() {
    let home = crate::storage::tests::Home::new();
    let local = crate::storage::tests::Home::new();
    let own = home.seed("cargo/registry/cache/own.crate");
    let moved = local.seed("horizon-launcher/cargo/registry/cache/itoa-0.4.8.crate");
    let mut storage = Storage::at(&home.0).unwrap();
    let cargo = local.0.join("horizon-launcher").join("cargo");
    storage.moved_cargo = Some(cargo.clone());
    let entries = storage.entries().unwrap();
    assert!(
        entries
            .iter()
            .any(|entry| entry.path == cargo && entry.category == Category::RustCompiler),
        "listed"
    );
    let report = storage.apply(entries, None, false).unwrap();
    let rust = report
        .rows
        .iter()
        .find(|row| row.category == Category::RustCompiler)
        .unwrap();
    assert!(rust.bytes >= 2 * 8192, "both homes counted: {}", rust.bytes);
    storage
        .apply(
            storage.entries().unwrap(),
            Some(Category::RustCompiler),
            false,
        )
        .unwrap();
    assert!(!moved.exists(), "the moved home is cleared");
    assert!(!own.exists(), "and the build folder's own");
    storage.moved_cargo = Some(local.0.join("nothing-here").join("cargo"));
    assert!(
        !storage
            .entries()
            .unwrap()
            .iter()
            .any(|entry| entry.path.starts_with(&local.0)),
        "a home that isn't there isn't listed"
    );
}

/// #16702: the moved Cargo home is every build folder's, and this build folder's lease
/// doesn't cover a build of another one. While such a build holds the home, as its lease does
/// (`native_mods::lease`), the Rust compiler row's clear keeps it and says why; once the build
/// has let go, the clear takes it. Eviction clears through the same `Entry::clear`.
#[test]
fn a_build_of_another_build_folder_keeps_the_moved_cargo_home_from_this_ones_clear() {
    let home = crate::storage::tests::Home::new();
    let local = crate::storage::tests::Home::new();
    let other = crate::storage::tests::Home::new();
    let moved = local.seed("horizon-launcher/cargo/registry/cache/itoa-0.4.8.crate");
    let cargo = local.0.join("horizon-launcher").join("cargo");
    let mut storage = Storage::at(&home.0).unwrap();
    storage.moved_cargo = Some(cargo.clone());
    let build = Cache::acquire(&other.0).unwrap().holding(Some(
        crate::rust_toolchain::hold_moved_cargo_home(&cargo).unwrap(),
    ));
    let clear = |storage: &Storage| {
        storage
            .apply_retaining(
                storage.entries().unwrap(),
                Some(Category::RustCompiler),
                false,
                true,
            )
            .unwrap()
    };
    let report = clear(&storage);
    assert!(moved.exists(), "kept while the other build holds it");
    let kept: Vec<&str> = report
        .rows
        .iter()
        .filter(|row| row.category == Category::RustCompiler)
        .flat_map(|row| &row.kept)
        .map(|kept| kept.reason.as_str())
        .collect();
    assert_eq!(kept.len(), 1, "{kept:?}");
    drop(build);
    clear(&storage);
    assert!(!moved.exists(), "cleared once it let go");
}

/// #19481: a `.trash-*` listed under two rows and cleared through one leaves neither row
/// counting it.
#[test]
fn a_clear_through_one_listing_empties_both_rows() {
    let home = crate::storage::tests::Home::new();
    home.seed("rust/.trash-1/payload");
    home.seed("rust/kept/payload");
    // A clear makes these locks in a unit root, and on NTFS the folder's own allocation grows
    // once they exist: start from that state so only the payload is freed.
    for lock in [".cargo-lock", ".package-cache", ".package-cache-mutate"] {
        fs::write(home.0.join("rust/.trash-1").join(lock), []).unwrap();
    }
    let storage = Storage::at(&home.0).unwrap();
    let root = Root::open(&home.0).unwrap();
    let trash = Path::new("rust/.trash-1");
    let entries = || {
        vec![
            Entry::fixed(&root, trash, Category::RustCompiler).unwrap(),
            Entry::fixed(&root, Path::new("rust/kept"), Category::OtherCaches).unwrap(),
            Entry::fixed(&root, trash, Category::OtherCaches).unwrap(),
        ]
    };
    let payload = allocated_bytes(&home.0.join("rust/.trash-1/payload")).unwrap();
    let before = storage.apply(entries(), None, false).unwrap();
    let report = storage
        .apply(entries(), Some(Category::RustCompiler), false)
        .unwrap();
    // A clear removes the files and keeps the folders.
    assert!(!home.0.join("rust/.trash-1/payload").exists());
    fn row(report: &Report, category: Category) -> &Row {
        report
            .rows
            .iter()
            .find(|row| row.category == category)
            .unwrap()
    }
    let before_rust = row(&before, Category::RustCompiler);
    let after_trash = allocated_bytes(&home.0.join("rust/.trash-1")).unwrap();
    let (rust, other) = (
        row(&report, Category::RustCompiler),
        row(&report, Category::OtherCaches),
    );
    assert!(payload > 0);
    assert_eq!(rust.bytes, before_rust.bytes);
    assert_eq!(rust.freed_bytes, before_rust.bytes - after_trash);
    assert_eq!(rust.freed_bytes, payload);
    assert_eq!(other.freed_bytes, rust.freed_bytes);
    assert_eq!(other.remaining_bytes, other.bytes - rust.freed_bytes);
}

/// #19481: a `.trash-*` listed under two rows counts once in the total and in what Clear
/// all can free, before and after a clear.
#[test]
fn a_unit_in_two_rows_counts_once_in_the_total() {
    let home = crate::storage::tests::Home::new();
    home.seed("rust/.trash-1/payload");
    home.seed("rust/kept/payload");
    let storage = Storage::at(&home.0).unwrap();
    let root = Root::open(&home.0).unwrap();
    let entries = || {
        let trash = Path::new("rust/.trash-1");
        vec![
            Entry::fixed(&root, trash, Category::RustCompiler).unwrap(),
            Entry::fixed(&root, Path::new("rust/kept"), Category::RustCompiler).unwrap(),
            Entry::fixed(&root, trash, Category::OtherCaches).unwrap(),
        ]
    };
    let once = allocated_bytes(&home.0.join("rust/.trash-1")).unwrap()
        + allocated_bytes(&home.0.join("rust/kept")).unwrap();
    let counted = storage.apply(entries(), None, false).unwrap();
    let rows: u64 = counted.rows.iter().map(|row| row.remaining_bytes).sum();
    assert!(rows > once, "the trash is in two rows");
    assert_eq!(counted.total_bytes, once);
    assert_eq!(counted.remaining_bytes, once);
    let cleared = storage
        .apply(entries(), Some(Category::RustCompiler), false)
        .unwrap();
    assert_eq!(cleared.total_bytes, once);
    // The folders a clear keeps, each once.
    let left = allocated_bytes(&home.0.join("rust/.trash-1")).unwrap()
        + allocated_bytes(&home.0.join("rust/kept")).unwrap();
    assert!(left < once);
    assert_eq!(cleared.remaining_bytes, left);
}

#[test]
fn refused_units_are_residual_with_bytes_and_reason() {
    let home = crate::storage::tests::Home::new();
    let file = home.seed("game/output");
    let storage = Storage::at(&home.0).unwrap();
    let root = Root::open(&home.0).unwrap();
    let entries = vec![Entry::fixed(&root, Path::new("game"), Category::BuildFiles).unwrap()];
    let directory = file.parent().unwrap();
    // Give inline-directory filesystems enough names to allocate directory blocks too.
    for index in 0..32 {
        fs::write(
            directory.join(format!("padding-{index:02}-{}", "x".repeat(180))),
            [],
        )
        .unwrap();
    }
    // Independent filesystem allocations, not the recursive production sum.
    let own_bytes = |path: &Path| {
        super::super::allocation(path, &fs::symlink_metadata(path).unwrap())
            .unwrap()
            .1
    };
    let bytes = own_bytes(directory)
        + fs::read_dir(directory)
            .unwrap()
            .map(|entry| own_bytes(&entry.unwrap().path()))
            .sum::<u64>();
    let report = storage.apply_retaining(entries, None, true, true).unwrap();
    let row = report
        .rows
        .iter()
        .find(|row| row.category == Category::BuildFiles)
        .unwrap();
    assert_eq!(row.bytes, bytes);
    assert_eq!(row.freed_bytes, 0);
    assert_eq!(row.remaining_bytes, bytes);
    assert_eq!(row.kept.len(), 1);
    assert_eq!(row.kept[0].bytes, bytes);
    assert!(!row.kept[0].reason.is_empty());
    assert!(file.exists());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "manual allocated 40 GiB proof; requires HORIZON_EVICTION_PROOF_ROOT in checkout scratch"]
fn allocated_forty_gib_cleanup_proof() {
    let path = PathBuf::from(
        std::env::var_os("HORIZON_EVICTION_PROOF_ROOT").expect("isolated proof root"),
    );
    fs::create_dir_all(&path).unwrap();
    let home = crate::storage::tests::Home(path.canonicalize().unwrap());
    for (folder, gib) in [
        ("rust/old", 12),
        ("cargo", 12),
        ("tmp", 4),
        ("native/patched/proof", 4),
        ("versions/native-leased", 4),
        ("versions/native-legacy", 4),
    ] {
        let file = home.seed(&format!("{folder}/payload"));
        assert!(std::process::Command::new("fallocate")
            .args(["-l", &format!("{gib}G")])
            .arg(file)
            .status()
            .unwrap()
            .success());
    }
    assert_eq!(backend::data_dir().canonicalize().unwrap(), home.0);
    let leased = home.0.join("versions/native-leased");
    let legacy = home.0.join("versions/native-legacy");
    for directory in [&leased, &legacy] {
        fs::write(directory.join(".installed"), b"").unwrap();
    }
    fs::write(
        leased.join(backend::CLIENT),
        horizon_platform::mod_package::holder::CAPABILITY,
    )
    .unwrap();
    fs::write(legacy.join(backend::CLIENT), b"pre-holder game").unwrap();
    crate::run_leases::publish(&leased).unwrap();
    let registry =
        horizon_platform::mod_package::runtime_leases::Registry::existing(&home.0).unwrap();
    let _game = registry
        .lock(
            &horizon_platform::mod_package::runtime_leases::open_directory(&leased).unwrap(),
            horizon_platform::mod_package::locks::LockMode::Shared,
        )
        .unwrap();
    let storage = Storage::at(&home.0).unwrap();
    assert!(matches!(Cache::acquire(&home.0), Err(Error::Busy)));
    let before = allocated_bytes(&home.0).unwrap();
    let now = std::time::SystemTime::now();
    let first = storage.evict_inventory(now).unwrap();
    let later = now + std::time::Duration::from_secs(8 * 86400);
    let second = storage.evict_inventory(later).unwrap();
    let freed: u64 = first
        .rows
        .iter()
        .chain(&second.rows)
        .map(|row| row.freed_bytes)
        .sum();
    let residual = allocated_bytes(&home.0).unwrap();
    println!("allocated_before={before} inventoried_before={} freed={freed} allocated_residual={residual}", first.total_bytes);
    assert!(before >= 40 * (1 << 30));
    assert!(freed >= 28 * (1 << 30));
    assert!(residual >= 12 * (1 << 30));
    assert!(residual < 25 * (1 << 30));
    assert!(leased.join("payload").exists());
    assert!(legacy.join("payload").exists());
    assert!(home.0.join("native/patched/proof/payload").exists());
    assert!(second.rows.iter().any(|row| row
        .kept
        .iter()
        .any(|kept| kept.bytes >= 4 * (1 << 30) && !kept.reason.is_empty())));
    assert!(matches!(Cache::acquire(&home.0), Err(Error::Busy)));
}
