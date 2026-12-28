use super::*;
use std::{
    cell::{Cell, RefCell},
    sync::atomic::AtomicU32,
    time::{Duration, Instant},
};

static NEXT_FIXTURE: AtomicU32 = AtomicU32::new(0);

struct FixtureDir(PathBuf);
impl Drop for FixtureDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture() -> FixtureDir {
    let source = crate::test_prepared::mandatory_prepared_root("block-behaviours.json");
    let dir = std::env::temp_dir().join(format!(
        "horizon-behaviour-cache-test-{}-{}",
        std::process::id(),
        NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed),
    ));
    fs::create_dir_all(dir.join("data/minecraft/tags/fluid")).unwrap();
    for file in [
        "facts.json",
        "block-behaviours.json",
        "gameplay-facts.json",
        "block-tags.json",
        "cached-collision.nbt",
    ] {
        fs::copy(source.join(file), dir.join(file)).unwrap();
    }
    for entry in fs::read_dir(source.join("data/minecraft/tags/fluid")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            fs::copy(
                entry.path(),
                dir.join("data/minecraft/tags/fluid")
                    .join(entry.file_name()),
            )
            .unwrap();
        }
    }
    copy_tree(
        &source.join("data/minecraft/tags/item"),
        &dir.join("data/minecraft/tags/item"),
    );
    FixtureDir(dir)
}

fn synthetic_fixture(prefix: &str) -> FixtureDir {
    let dir = std::env::temp_dir().join(format!(
        "{prefix}-{}-{}",
        std::process::id(),
        NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed),
    ));
    let root = FixtureDir(dir);
    fs::create_dir_all(root.0.join("data/minecraft/tags/fluid")).unwrap();
    for file in [
        "facts.json",
        "block-behaviours.json",
        "gameplay-facts.json",
        "block-tags.json",
        "cached-collision.nbt",
    ] {
        fs::write(root.0.join(file), file).unwrap();
    }
    root
}

/// Copy a tag folder tree (nested tag files included) into the fixture.
fn copy_tree(source: &Path, dest: &Path) {
    if !source.is_dir() {
        return;
    }
    fs::create_dir_all(dest).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &dest.join(entry.file_name()));
        } else {
            fs::copy(entry.path(), dest.join(entry.file_name())).unwrap();
        }
    }
}

#[test]
#[ignore = "daily"]
fn resolved_snapshot_roundtrips_all_fields() {
    let root = fixture();
    let registry = super::super::load_registry(&root.0).unwrap();
    let original = super::super::load_uncached(&registry, &root.0).unwrap();
    let captured = Snapshot::capture(&original);
    let restored = captured.restore(&registry).unwrap();
    let fields = |behaviours: &Behaviours| {
        let mut snapshot = Snapshot::capture(behaviours);
        // An item tag is a set: its members come in any order.
        snapshot.item_tags.values_mut().for_each(|tag| tag.sort());
        serde_json::to_value(snapshot).unwrap()
    };
    assert_eq!(
        fields(&original),
        fields(&restored),
        "all resolved fields, shape grids and identities should roundtrip",
    );
}

#[test]
#[ignore = "daily"]
fn resolved_hot_tag_predicates_match_named_queries_on_fresh_and_cached_loads() {
    let root = fixture();
    let registry = super::super::load_registry(&root.0).unwrap();
    let dir = root.0.join("game/.horizon-cache");
    let bindings = [
        ("minecraft:fire", "minecraft:fire"),
        ("minecraft:blocks_lava_fire_spread", "minecraft:stone"),
        ("minecraft:all_hanging_signs", "minecraft:redstone_torch"),
        (
            "minecraft:wall_hanging_signs",
            "minecraft:redstone_wall_torch",
        ),
        ("minecraft:speleothems", "minecraft:pointed_dripstone"),
        ("minecraft:nether_portal_frame", "minecraft:obsidian"),
    ];
    let stone = registry.default_state("minecraft:stone").unwrap();
    for present in [true, false] {
        let mut definitions = serde_json::Map::new();
        let mut define = |name: &str, member: &str| {
            let tag = serde_json::json!({ "values": [member] }).to_string();
            definitions.insert(name.into(), tag.into());
        };
        define("test:arbitrary", "minecraft:stone");
        if present {
            for (tag, member) in bindings {
                define(tag, member);
            }
        }
        fs::write(
            root.0.join("block-tags.json"),
            serde_json::to_vec(&definitions).unwrap(),
        )
        .unwrap();

        assert!(load_from(&dir, &registry, &root.0).is_none());
        let fresh = super::super::load_uncached(&registry, &root.0).unwrap();
        write(&dir, &registry, &root.0, &fresh, &all_stamps(&root.0)).unwrap();
        let cached = load_from(&dir, &registry, &root.0).expect("cache hit");

        for b in [&fresh, &cached] {
            let hot = &b.hot_tags;
            let handles = [
                hot.fire.as_deref(),
                hot.lava_fire_spread.as_deref(),
                hot.all_hanging_signs.as_deref(),
                hot.wall_hanging_signs.as_deref(),
                hot.speleothems.as_deref(),
                hot.nether_portal_frame.as_deref(),
            ];
            let predicate =
                |state, tag: Option<&BlockSet>| tag.is_some_and(|set| b.in_set(state, set));
            for ((name, member), handle) in bindings.into_iter().zip(handles) {
                let state = registry.default_state(member).unwrap();
                for tag in [handle, b.tag(name)] {
                    assert_eq!(tag.is_some(), present, "{name}");
                    assert_eq!(predicate(state, tag), present, "{name} member");
                    assert!(!predicate(b.air(), tag), "{name} nonmember");
                }
            }
            assert!(predicate(stone, b.tag("test:arbitrary")));
        }
    }
}

/// A folder's sources are hashed once while they stay as they are; a
/// file rewritten at the same length is hashed again.
#[test]
fn sources_are_hashed_once_until_a_file_changes() {
    let root = synthetic_fixture("horizon-sources-digest-test");
    let tags = root.0.join("block-tags.json");
    fs::File::options()
        .write(true)
        .open(&tags)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH)
        .unwrap();
    let entries = || {
        SOURCES
            .lock()
            .unwrap()
            .iter()
            .filter(|(stamps, ..)| stamps[0].0.starts_with(&root.0))
            .count()
    };
    let first = sources_digest(&root.0, KeyUse::Find).unwrap();
    assert_eq!(sources_digest(&root.0, KeyUse::Find).unwrap(), first);
    assert_eq!(entries(), 1);
    let mut bytes = fs::read(&tags).unwrap();
    bytes[0] ^= 1;
    fs::write(&tags, bytes).unwrap();
    assert_ne!(sources_digest(&root.0, KeyUse::Find).unwrap(), first);
    assert_eq!(entries(), 2);
}

thread_local! {
    /// This test's [`now`], the real time without one.
    static CLOCK: Cell<Option<SystemTime>> = const { Cell::new(None) };
    /// A folder and the one [`open_source`] finds in its place.
    static LINK: RefCell<Option<(PathBuf, PathBuf)>> = const { RefCell::new(None) };
}
/// The time a digest's files are told settled by: set by a test that doesn't
/// wait until its own files are.
pub(super) fn now() -> SystemTime {
    CLOCK.get().unwrap_or_else(SystemTime::now)
}
/// Long after every change a test makes.
fn later() -> Option<SystemTime> {
    Some(SystemTime::now() + Duration::from_secs(86_400))
}
/// The file a source's path leads to while it is hashed or parsed.
pub(super) fn open_source(path: &Path) -> io::Result<fs::File> {
    LINK.with_borrow(|link| match link {
        Some((from, to)) => match path.strip_prefix(from) {
            Ok(name) => fs::File::open(to.join(name)),
            Err(_) => fs::File::open(path),
        },
        None => fs::File::open(path),
    })
}

fn all_stamps(root: &Path) -> SourceStamps {
    path_stamps(&source_paths(root).unwrap()).unwrap()
}

/// Forget what this process knows of the files under `root`, as a new one.
fn forget(root: &Path) {
    let mut known = SOURCES.lock().unwrap();
    known.retain(|(stamps, ..)| !stamps[0].0.starts_with(root));
}

fn change_of(path: &Path) -> Option<FileChange> {
    file_change(&fs::File::open(path).ok()?)
}

/// Put `text` in `path` under the modification time `at`, and under another
/// change time than what was there had, where the file system keeps one: some
/// step by a second.
fn put_back(path: &Path, text: &str, at: SystemTime) {
    let before = change_of(path);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        fs::write(path, text).unwrap();
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(at).unwrap();
        if before.is_none() || change_of(path) != before {
            return;
        }
        assert!(Instant::now() < deadline, "the change time stands still");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A later start takes the digest an earlier one kept without reading the
/// files, and hashes them again once one changed, by its times or not.
#[test]
fn a_later_start_reads_the_sources_only_once_they_change() {
    let root = synthetic_fixture("horizon-kept-digest-test");
    let cache = root.0.join("game/.horizon-cache");
    let kept_file = cache.join(kept_digests::FILE_NAME);
    let tags = root.0.join("block-tags.json");
    let paths = [tags.clone()];
    let old = SystemTime::now() - Duration::from_secs(86_400);
    let digest = |key_use| paths_digest_in(Some(&cache), &root.0, &paths, key_use).unwrap();
    let start = || {
        forget(&root.0);
        digest(KeyUse::Find)
    };
    put_back(&tags, "[1]", old);
    let Some(change) = change_of(&tags) else {
        // Nothing to tell a change by: every start hashes.
        CLOCK.set(later());
        start();
        assert!(!kept_file.exists());
        return;
    };
    // Changed only a second ago, whatever its modification time says.
    let changed = SystemTime::UNIX_EPOCH + Duration::from_nanos(change.time as u64);
    CLOCK.set(Some(changed + Duration::from_secs(1)));
    let first = start();
    assert!(!kept_file.exists());
    CLOCK.set(later());
    assert_eq!(start(), first);
    assert!(kept_file.exists());

    // Another digest kept for the same file shows that it is not read, and
    // that a snapshot is stored under the digest of its contents all the same.
    let sources = kept_digests::sources(&root.0, &path_stamps(&paths).unwrap()).unwrap();
    kept_digests::put(&cache, sources, [7; 32]).unwrap();
    assert_eq!(start(), [7; 32]);
    assert_eq!(digest(KeyUse::Store), first);
    assert_eq!(digest(KeyUse::Find), first);

    // The same length and modification time over other contents.
    put_back(&tags, "[2]", old);
    let second = start();
    assert_ne!(second, first);
    put_back(&tags, "[1]", old);
    assert_eq!(start(), first);

    // Another root's digest stays while that root does.
    let kept_of = |root: &Path| {
        let stamps = path_stamps(&[root.join("block-tags.json")]).unwrap();
        kept_digests::sources(root, &stamps).unwrap()
    };
    let other = synthetic_fixture("horizon-kept-digest-other-test");
    let gone = kept_of(&other.0);
    kept_digests::put(&cache, kept_of(&other.0), [8; 32]).unwrap();
    kept_digests::put(&cache, kept_of(&root.0), first).unwrap();
    assert_eq!(kept_digests::get(&cache, &gone), Some([8; 32]));
    drop(other);
    kept_digests::put(&cache, kept_of(&root.0), first).unwrap();
    assert_eq!(kept_digests::get(&cache, &gone), None);

    // A broken file of kept digests is as good as none.
    fs::write(&kept_file, b"broken").unwrap();
    assert_eq!(start(), first);
}

/// The sources' folder is a link that leads to another tree only while they are
/// opened: that tree's digest is not kept for this one's files, in memory or in
/// the cache folder, and no snapshot is stored under it.
#[test]
fn a_digest_is_kept_only_for_the_files_it_was_read_from() {
    let root = synthetic_fixture("horizon-linked-digest-test");
    let other = synthetic_fixture("horizon-linked-digest-other-test");
    let cache = root.0.join("game/.horizon-cache");
    let paths = [root.0.join("block-tags.json")];
    fs::write(&paths[0], "[1]").unwrap();
    // Another length too, which tells them apart on every file system.
    fs::write(other.0.join("block-tags.json"), "[2, 2]").unwrap();
    CLOCK.set(later());
    let digest = |key_use| paths_digest_in(Some(&cache), &root.0, &paths, key_use);
    let own = digest(KeyUse::Store).unwrap();
    forget(&root.0);
    let _ = fs::remove_dir_all(&cache);

    LINK.set(Some((root.0.clone(), other.0.clone())));
    assert_ne!(digest(KeyUse::Find).unwrap(), own);
    assert!(digest(KeyUse::Store).is_err());
    LINK.set(None);
    assert_eq!(digest(KeyUse::Find).unwrap(), own);
    forget(&root.0);
    assert_eq!(digest(KeyUse::Find).unwrap(), own);
}

/// Behaviours built from a file their caller parsed earlier are stored only
/// while that file is still the one it parsed.
#[test]
fn a_source_changed_since_its_caller_read_it_stops_the_store() {
    let root = synthetic_fixture("horizon-read-earlier-test");
    let behaviours = root.0.join("block-behaviours.json");
    let read = path_stamps(std::slice::from_ref(&behaviours)).unwrap();
    assert_eq!(
        stamps_still_as_read(&root.0, &read),
        Some(all_stamps(&root.0))
    );
    fs::write(&behaviours, "another one").unwrap();
    assert_eq!(stamps_still_as_read(&root.0, &read), None);
}

/// `facts.json` replaced by one of the same length and modification time and
/// put back, over starts that keep both the digests and the registry's
/// snapshot, once more while a start reads it, and by a link that leads to
/// another tree only while a start opens it to parse.
#[test]
fn a_swapped_facts_file_never_serves_the_other_ones_registry() {
    let root = synthetic_fixture("horizon-swapped-facts-test");
    let cache = root.0.join("game/.horizon-cache");
    let facts = root.0.join("facts.json");
    CLOCK.set(later());
    let old = SystemTime::now() - Duration::from_secs(86_400);
    let other = synthetic_fixture("horizon-swapped-facts-other-test");
    let install_in = |root: &Path, block: &str| {
        let row = |id: &str, air: bool| format!(r#"["{id}",{air},false,"","{id}"]"#);
        let json = format!(
            r#"{{"defaults":{{"minecraft:air":0,"{block}":1}},"states":[{},{}]}}"#,
            row("minecraft:air", true),
            row(block, false),
        );
        put_back(&root.join("facts.json"), &json, old);
    };
    let install = |block: &str| install_in(&root.0, block);
    // `load_registry_with_flags` as a new process runs it, `then` between its
    // read and its store: the second block's name, and whether it came from a
    // snapshot.
    let start = |then: &dyn Fn()| {
        forget(&root.0);
        let (loaded, kept) = match load_registry_from(&cache, &root.0) {
            Some(loaded) => (loaded, true),
            None => {
                let (bytes, before) = read_registry_source(&root.0).unwrap();
                let loaded = BlockRegistry::from_facts_json_bytes(&bytes).unwrap();
                then();
                let _ = write_registry(&cache, &root.0, &loaded.0, &loaded.1, &before);
                (loaded, false)
            }
        };
        (loaded.0.state(BlockStateId(1)).unwrap().name.clone(), kept)
    };
    let of = |name: &str, kept: bool| (name.to_owned(), kept);
    install("test:one");
    if change_of(&facts).is_none() {
        return;
    }
    assert_eq!(start(&|| {}), of("test:one", false));
    assert_eq!(start(&|| {}), of("test:one", true));
    install("test:two");
    assert_eq!(start(&|| {}), of("test:two", false));
    install("test:one");
    assert_eq!(start(&|| {}), of("test:one", false));

    install("test:two");
    assert_eq!(start(&|| install("test:six")), of("test:two", false));
    assert_eq!(start(&|| {}), of("test:six", false));
    assert_eq!(start(&|| {}), of("test:six", true));

    install("test:one");
    install_in(&other.0, "test:two");
    LINK.set(Some((root.0.clone(), other.0.clone())));
    // Its lookup hashes the other tree too, which has no snapshot.
    assert_eq!(start(&|| LINK.set(None)), of("test:two", false));
    assert_eq!(start(&|| {}), of("test:one", false));
    assert_eq!(start(&|| {}), of("test:one", true));
}

/// An item tag file is a resolved source: changing one (here at the same
/// length) changes the digest, so a tag-only bundle update cannot serve
/// a stale snapshot.
#[test]
fn an_item_tag_change_changes_the_sources_digest() {
    let root = synthetic_fixture("horizon-item-tag-digest-test");
    let axes = root.0.join("data/minecraft/tags/item/axes.json");
    fs::create_dir_all(axes.parent().unwrap()).unwrap();
    fs::write(&axes, r#"{"values":["minecraft:iron_axe"]}"#).unwrap();
    fs::File::options()
        .write(true)
        .open(&axes)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH)
        .unwrap();
    let first = sources_digest(&root.0, KeyUse::Find).unwrap();
    let mut bytes = fs::read(&axes).unwrap();
    bytes[0] ^= 1;
    fs::write(&axes, &bytes).unwrap();
    assert_ne!(sources_digest(&root.0, KeyUse::Find).unwrap(), first);
}

#[test]
#[ignore = "daily"]
fn cache_invalidates_sources_and_recovers_from_corruption() {
    let root = fixture();
    // The game's cache folder, apart from the resources.
    let dir = root.0.join("game/.horizon-cache");
    let registry = super::super::load_registry(&root.0).unwrap();
    // What `data::load` does once `set_dir` gave it a folder.
    let load_or_build = || {
        load_from(&dir, &registry, &root.0).unwrap_or_else(|| {
            let built = super::super::load_uncached(&registry, &root.0).unwrap();
            write(&dir, &registry, &root.0, &built, &all_stamps(&root.0)).unwrap();
            built
        })
    };
    assert!(load_from(&dir, &registry, &root.0).is_none());
    let initial = load_or_build();
    assert!(dir.join(FILE_NAME).is_file());
    assert!(
        !root.0.join(FILE_NAME).exists(),
        "the resource folder stays untouched"
    );
    let hit = load_from(&dir, &registry, &root.0).expect("cache hit");
    assert_eq!(initial.table.state_count(), hit.table.state_count());
    let tags = root.0.join("block-tags.json");
    fs::OpenOptions::new()
        .append(true)
        .open(&tags)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    assert!(
        load_from(&dir, &registry, &root.0).is_none(),
        "changed resource must invalidate"
    );
    load_or_build();
    assert!(
        load_from(&dir, &registry, &root.0).is_some(),
        "fallback should replace cache"
    );
    let cache_file = dir.join(FILE_NAME);
    let mut bytes = fs::read(&cache_file).unwrap();
    bytes[80] ^= 0x80;
    fs::write(&cache_file, bytes).unwrap();
    assert!(
        load_from(&dir, &registry, &root.0).is_none(),
        "checksum failure must invalidate"
    );
    load_or_build();
    assert!(load_from(&dir, &registry, &root.0).is_some());
    // A snapshot written under another key (another build of the game,
    // other resources) is never trusted.
    let mut other = fs::read(&cache_file).unwrap();
    other[12] ^= 1;
    fs::write(&cache_file, other).unwrap();
    assert!(load_from(&dir, &registry, &root.0).is_none());
}

/// The content digest depends on the bytes alone: a small file is its
/// SHA-256, a bigger one the digest of its 4 MB pieces' digests — the same
/// on any machine and thread count.
#[test]
fn content_hash_pieces_in_order() {
    assert_eq!(
        hash_contents(b"abc"),
        <[u8; 32]>::from(Sha256::digest(b"abc"))
    );
    let bytes = vec![7u8; HASH_PIECE * 2 + 3];
    let mut hasher = Sha256::new();
    for piece in bytes.chunks(HASH_PIECE) {
        hasher.update(Sha256::digest(piece));
    }
    assert_eq!(hash_contents(&bytes), <[u8; 32]>::from(hasher.finalize()));
}

/// A snapshot key is the format version plus the resource and registry
/// digests: an unrelated `Cargo.lock` edit (not a resolved source) leaves
/// both keys alone, while a changed resource file — or, for the behaviour
/// key, a different format version — moves them.
#[test]
fn snapshot_keys_track_resources_and_version_not_the_lockfile() {
    let root = synthetic_fixture("horizon-snapshot-key-test");
    let registry = BlockRegistry::from_facts_json(
        &br#"{"states":[
                ["minecraft:air",true,false,"Block{minecraft:air}",{"id":"minecraft:air"}],
                ["minecraft:stone",false,false,"Block{minecraft:stone}",{"id":"minecraft:stone"}]
            ],"defaults":{"minecraft:air":0,"minecraft:stone":1}}"#[..],
    )
    .unwrap();
    fs::write(root.0.join("Cargo.lock"), "one\n").unwrap();
    let key = fingerprint(&registry, &root.0, KeyUse::Find).unwrap();
    let registry_key = registry_fingerprint(&root.0.join("cache"), &root.0, KeyUse::Find).unwrap();

    fs::write(root.0.join("Cargo.lock"), "two, an unrelated edit\n").unwrap();
    assert_eq!(fingerprint(&registry, &root.0, KeyUse::Find).unwrap(), key);
    assert_eq!(
        registry_fingerprint(&root.0.join("cache"), &root.0, KeyUse::Find).unwrap(),
        registry_key
    );
    assert_ne!(
        keyed_fingerprint(
            b"horizon resolved behaviours 2",
            VERSION + 1,
            &registry,
            &root.0,
            KeyUse::Find
        )
        .unwrap(),
        key
    );

    fs::OpenOptions::new()
        .append(true)
        .open(root.0.join("block-tags.json"))
        .unwrap()
        .write_all(b"x")
        .unwrap();
    assert_ne!(fingerprint(&registry, &root.0, KeyUse::Find).unwrap(), key);
    fs::OpenOptions::new()
        .append(true)
        .open(root.0.join("facts.json"))
        .unwrap()
        .write_all(b"x")
        .unwrap();
    assert_ne!(
        registry_fingerprint(&root.0.join("cache"), &root.0, KeyUse::Find).unwrap(),
        registry_key
    );
}

/// `facts.json` alone is a registry fixture's whole resource root.
fn facts_fixture() -> FixtureDir {
    let source = crate::test_prepared::mandatory_prepared_root("facts.json");
    let dir = std::env::temp_dir().join(format!(
        "horizon-registry-cache-test-{}-{}",
        std::process::id(),
        NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed),
    ));
    fs::create_dir_all(&dir).unwrap();
    fs::copy(source.join("facts.json"), dir.join("facts.json")).unwrap();
    FixtureDir(dir)
}

#[test]
#[ignore = "daily"]
fn registry_snapshot_roundtrips_and_recovers_from_corruption() {
    let root = facts_fixture();
    let (registry, flags) = BlockRegistry::from_facts_json_with_flags(
        std::fs::File::open(root.0.join("facts.json")).unwrap(),
    )
    .unwrap();
    // The game's cache folder, apart from the resources.
    let dir = root.0.join("game/.horizon-cache");
    assert!(load_registry_from(&dir, &root.0).is_none());
    write_registry(
        &dir,
        &root.0,
        &registry,
        &flags,
        &read_registry_source(&root.0).unwrap().1,
    )
    .unwrap();
    assert!(
        !root.0.join(REGISTRY_FILE_NAME).exists(),
        "the resource folder stays untouched"
    );
    let (hit, hit_flags) = load_registry_from(&dir, &root.0).expect("cache hit");
    assert_eq!(hit.len(), registry.len());
    assert_eq!(hit_flags, flags);
    let mut names = std::collections::BTreeSet::new();
    for i in 0..registry.len() as u32 {
        let id = BlockStateId(i);
        assert_eq!(hit.state(id), registry.state(id));
        assert_eq!(hit.id(registry.state(id).unwrap()), Some(id));
        names.insert(&registry.state(id).unwrap().name);
    }
    for name in names {
        assert_eq!(hit.default_state(name), registry.default_state(name));
    }
    // A changed source invalidates; the loader rebuilds and replaces it.
    fs::OpenOptions::new()
        .append(true)
        .open(root.0.join("facts.json"))
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    assert!(
        load_registry_from(&dir, &root.0).is_none(),
        "changed resource must invalidate"
    );
    write_registry(
        &dir,
        &root.0,
        &registry,
        &flags,
        &read_registry_source(&root.0).unwrap().1,
    )
    .unwrap();
    assert!(load_registry_from(&dir, &root.0).is_some());
    let cache_file = dir.join(REGISTRY_FILE_NAME);
    let mut bytes = fs::read(&cache_file).unwrap();
    bytes[80] ^= 0x80;
    fs::write(&cache_file, bytes).unwrap();
    assert!(
        load_registry_from(&dir, &root.0).is_none(),
        "checksum failure must invalidate"
    );
    // A snapshot written under another key is never trusted.
    write_registry(
        &dir,
        &root.0,
        &registry,
        &flags,
        &read_registry_source(&root.0).unwrap().1,
    )
    .unwrap();
    let mut other = fs::read(&cache_file).unwrap();
    other[12] ^= 1;
    fs::write(&cache_file, other).unwrap();
    assert!(load_registry_from(&dir, &root.0).is_none());
}

/// The collision table the core phase resolved is the one the behaviours
/// read: sharing it leaves every resolved table identical.
#[test]
#[ignore = "daily"]
fn shared_collision_shapes_build_the_same_behaviours() {
    let root = fixture();
    let registry = super::super::load_registry(&root.0).unwrap();
    let plain = super::super::load(&registry, &root.0).unwrap();
    let file =
        crate::registry::BlockTableFile::open(&root.0.join("cached-collision.nbt"), &registry)
            .unwrap();
    let shapes =
        crate::collision::CachedCollisionRegistry::from_table(file.table("collision").unwrap())
            .unwrap();
    let shared = super::super::load_with_shapes(&registry, &root.0, &shapes, None).unwrap();
    let captured = |behaviours: &Behaviours| {
        let mut value = serde_json::to_value(Snapshot::capture(behaviours)).unwrap();
        // Item tags are sets, written in HashSet iteration order, which
        // differs between two loads; they are no part of the shape tables.
        value.as_object_mut().unwrap().remove("item_tags");
        value
    };
    let (left, right) = (captured(&plain), captured(&shared));
    fn first_diff(a: &serde_json::Value, b: &serde_json::Value, path: &str) -> Option<String> {
        use serde_json::Value;
        match (a, b) {
            (Value::Object(a), Value::Object(b)) => {
                for (key, a) in a {
                    match b.get(key) {
                        Some(b) => {
                            if let Some(d) = first_diff(a, b, &format!("{path}.{key}")) {
                                return Some(d);
                            }
                        }
                        None => return Some(format!("{path}.{key}: only on the left")),
                    }
                }
                b.keys()
                    .find(|key| !a.contains_key(*key))
                    .map(|key| format!("{path}.{key}: only on the right"))
            }
            (Value::Array(a), Value::Array(b)) => {
                if a.len() != b.len() {
                    return Some(format!("{path}: {} against {}", a.len(), b.len()));
                }
                a.iter()
                    .zip(b)
                    .enumerate()
                    .find_map(|(i, (a, b))| first_diff(a, b, &format!("{path}[{i}]")))
            }
            _ => (a != b).then(|| {
                let short =
                    |v: &serde_json::Value| v.to_string().chars().take(120).collect::<String>();
                format!("{path}: {} against {}", short(a), short(b))
            }),
        }
    }
    if let Some(diff) = first_diff(&left, &right, "") {
        panic!("shared collision changes the tables: {diff}");
    }
}
