use super::*;
use std::sync::atomic::AtomicU32;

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
    assert_eq!(
        serde_json::to_value(Snapshot::capture(&original)).unwrap(),
        serde_json::to_value(Snapshot::capture(&restored)).unwrap(),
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
        write(&dir, &registry, &root.0, &fresh).unwrap();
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
            .filter(|(stamps, _)| stamps[0].0.starts_with(&root.0))
            .count()
    };
    let first = sources_digest(&root.0).unwrap();
    assert_eq!(sources_digest(&root.0).unwrap(), first);
    assert_eq!(entries(), 1);
    let mut bytes = fs::read(&tags).unwrap();
    bytes[0] ^= 1;
    fs::write(&tags, bytes).unwrap();
    assert_ne!(sources_digest(&root.0).unwrap(), first);
    assert_eq!(entries(), 2);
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
    let first = sources_digest(&root.0).unwrap();
    let mut bytes = fs::read(&axes).unwrap();
    bytes[0] ^= 1;
    fs::write(&axes, &bytes).unwrap();
    assert_ne!(sources_digest(&root.0).unwrap(), first);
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
            write(&dir, &registry, &root.0, &built).unwrap();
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
    let key = fingerprint(&registry, &root.0).unwrap();
    let registry_key = registry_fingerprint(&root.0).unwrap();

    fs::write(root.0.join("Cargo.lock"), "two, an unrelated edit\n").unwrap();
    assert_eq!(fingerprint(&registry, &root.0).unwrap(), key);
    assert_eq!(registry_fingerprint(&root.0).unwrap(), registry_key);
    assert_ne!(
        keyed_fingerprint(
            b"horizon resolved behaviours 2",
            VERSION + 1,
            &registry,
            &root.0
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
    assert_ne!(fingerprint(&registry, &root.0).unwrap(), key);
    fs::OpenOptions::new()
        .append(true)
        .open(root.0.join("facts.json"))
        .unwrap()
        .write_all(b"x")
        .unwrap();
    assert_ne!(registry_fingerprint(&root.0).unwrap(), registry_key);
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
    write_registry(&dir, &root.0, &registry, &flags).unwrap();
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
    write_registry(&dir, &root.0, &registry, &flags).unwrap();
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
    write_registry(&dir, &root.0, &registry, &flags).unwrap();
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
    let shared = super::super::load_with_shapes(&registry, &root.0, &shapes).unwrap();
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
