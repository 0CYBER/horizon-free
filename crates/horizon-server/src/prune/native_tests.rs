use super::{Chunk, NATIVE_LEVEL, STAGING, recover, run};
use horizon_platform::world::{
    compression::Compression,
    nbt::{self, Limits, NamedTag, Tag},
    session_lock::SessionLock,
    world_storage::NATIVE_STORE,
};
use horizon_server_launch::prune::Settings;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn temp(name: &str) -> PathBuf {
    super::tests::temp(name)
}

fn settings(radius: u32) -> Settings {
    Settings {
        spawn_radius: radius,
        ..Settings::default()
    }
}

fn native_record(
    c: Chunk,
    ticks: Option<i64>,
    stamp: u64,
    delta: bool,
    section_filler: usize,
) -> Vec<u8> {
    let mut entries: Vec<(&str, Tag)> = vec![
        ("DataVersion", Tag::Int(4700)),
        ("xPos", Tag::Int(c.0)),
        ("zPos", Tag::Int(c.1)),
        ("Status", Tag::String("minecraft:full".into())),
        ("sections", Tag::List(Vec::new())),
    ];
    if let Some(t) = ticks {
        entries.push(("InhabitedTime", Tag::Long(t)));
    }
    let rest_tag = NamedTag {
        name: Default::default(),
        tag: Tag::compound(entries),
    };
    let rest_bytes = nbt::write_named(&rest_tag, Limits::saved()).unwrap();
    let flags = u8::from(delta) * 2;
    let mut payload = vec![1u8, flags];
    payload.extend(c.0.to_le_bytes());
    payload.extend(c.1.to_le_bytes());
    payload.extend(100u32.to_le_bytes()); // block states
    payload.extend(stamp.to_le_bytes());
    payload.extend(0u32.to_le_bytes()); // tail offset placeholder
    payload.extend((-4i16).to_le_bytes()); // first section Y
    payload.push(24u8); // section count
    for hash in [1u64, 2u64, 3u64] {
        payload.extend(hash.to_le_bytes());
    }
    if delta {
        payload.extend_from_slice(&[0u8; 3]); // 24 sections -> 3-byte empty mask
    }
    payload.resize(payload.len() + section_filler, 0x5A);
    let tail_offset = payload.len() as u32;
    payload[22..26].copy_from_slice(&tail_offset.to_le_bytes());
    payload.push(0); // 0 block ticks
    payload.push(0); // 0 fluid ticks
    payload.extend((rest_bytes.len() as u32).to_le_bytes());
    payload.extend(rest_bytes);

    let mut record = Vec::with_capacity(1 + payload.len() + 8);
    record.push(0x40); // NATIVE_NONE
    record.extend(payload);
    let sum = xxhash_rust::xxh3::xxh3_64(&record);
    record.extend(sum.to_le_bytes());
    record
}

fn native_nbt_record(c: Chunk, ticks: Option<i64>) -> Vec<u8> {
    let mut entries: Vec<(&str, Tag)> = vec![
        ("DataVersion", Tag::Int(4700)),
        ("xPos", Tag::Int(c.0)),
        ("zPos", Tag::Int(c.1)),
        ("Status", Tag::String("minecraft:surface".into())),
    ];
    if let Some(t) = ticks {
        entries.push(("InhabitedTime", Tag::Long(t)));
    }
    let tag = NamedTag {
        name: Default::default(),
        tag: Tag::compound(entries),
    };
    horizon_chunk_codec::encode_tag(&tag, horizon_chunk_codec::Codec::default()).unwrap()
}

fn native_open(store_dir: &Path, read_only: bool) -> horizon_chunk_store::sector::SectorStore {
    let vfs: std::sync::Arc<dyn horizon_chunk_store::vfs::Vfs> = std::sync::Arc::new(
        horizon_chunk_store::vfs::RealVfs::new(horizon_chunk_store::vfs::SyncMode::Full),
    );
    horizon_chunk_store::sector::SectorStore::open(
        vfs,
        store_dir,
        horizon_chunk_store::sector::SectorOptions {
            commit_each_flush: true,
            recover_whole_regions: true,
            read_only,
            ..horizon_chunk_store::sector::SectorOptions::default()
        },
    )
    .unwrap()
}

fn native_level_dat_with_spawn(x: i32, z: i32) -> Vec<u8> {
    let root = NamedTag {
        name: Default::default(),
        tag: Tag::compound([(
            "Data",
            Tag::compound([(
                "spawn",
                Tag::compound([("pos", Tag::IntArray(vec![x, 64, z]))]),
            )]),
        )]),
    };
    let bytes = nbt::write_named(&root, Limits::saved()).unwrap();
    Compression::Gzip.encode(&bytes).unwrap()
}

pub(crate) fn native_world(name: &str) -> (PathBuf, PathBuf) {
    use horizon_chunk_store::{KIND_ENTITIES, KIND_PART, KIND_POI, Key, RecordStore};
    let dir = temp(name);
    let world = dir.join("world");
    let ow = world.join("dimensions/minecraft/overworld");
    let store_dir = ow.join(NATIVE_STORE);
    fs::create_dir_all(&store_dir).unwrap();
    fs::write(world.join(NATIVE_LEVEL), native_level_dat_with_spawn(0, 0)).unwrap();

    let store = native_open(&store_dir, false);
    let mut records: Vec<(Key, Vec<u8>)> = vec![
        // Kept (inhabited) and its ring of 8.
        (
            Key::chunk(70, 5),
            native_record((70, 5), Some(50_000), 10, false, 128),
        ),
        // Base has 0, matching delta has 5000 -> kept by delta InhabitedTime!
        (
            Key::chunk(75, 5),
            native_record((75, 5), Some(0), 20, false, 128),
        ),
        (
            Key::new(KIND_PART, 75, 5),
            native_record((75, 5), Some(5_000), 20, true, 64),
        ),
        // Base has 5000, stale delta (different stamp) has 0 -> kept by base!
        (
            Key::chunk(78, 5),
            native_record((78, 5), Some(5_000), 30, false, 128),
        ),
        (
            Key::new(KIND_PART, 78, 5),
            native_record((78, 5), Some(0), 99, true, 64),
        ),
        // Base has 0, matching delta has 10 (< 1200) -> pruned (base, delta, entities, poi)!
        (
            Key::chunk(82, 5),
            native_record((82, 5), Some(0), 40, false, 16_384),
        ),
        (
            Key::new(KIND_PART, 82, 5),
            native_record((82, 5), Some(10), 40, true, 8_192),
        ),
        (
            Key::new(KIND_ENTITIES, 82, 5),
            native_nbt_record((82, 5), Some(0)),
        ),
        (
            Key::new(KIND_POI, 82, 5),
            native_nbt_record((82, 5), Some(0)),
        ),
        // Proto chunk (NBT record) with 0 ticks -> pruned.
        (Key::chunk(86, 5), native_nbt_record((86, 5), Some(0))),
        // Unreadable chunk (corrupt bytes) -> kept, plus its ring neighbor (89, 5).
        (Key::chunk(90, 5), vec![0x40, 1, 2, 3]),
        (
            Key::chunk(89, 5),
            native_record((89, 5), Some(0), 50, false, 128),
        ),
        // Entities for kept chunk (70, 5) must stay.
        (
            Key::new(KIND_ENTITIES, 70, 5),
            native_nbt_record((70, 5), Some(0)),
        ),
        // Spawn region: kept by spawn_radius.
        (
            Key::chunk(0, 0),
            native_record((0, 0), Some(0), 60, false, 128),
        ),
        // Region r.5.5: solely barely-visited chunk -> emptied & shrunk.
        (
            Key::chunk(170, 170),
            native_record((170, 170), Some(5), 70, false, 32_768),
        ),
        (
            Key::new(KIND_ENTITIES, 170, 170),
            native_nbt_record((170, 170), Some(0)),
        ),
    ];
    for dx in -1..=1 {
        for dz in -1..=1 {
            if (dx, dz) != (0, 0) {
                let c = (70 + dx, 5 + dz);
                records.push((
                    Key::chunk(c.0, c.1),
                    native_record(c, Some(10), 100, false, 64),
                ));
            }
        }
    }
    let batch: Vec<_> = records
        .iter()
        .map(|(k, v)| (*k, Some(v.as_slice())))
        .collect();
    store.write(&batch).unwrap();
    store.sync().unwrap();
    store.close().unwrap();
    (dir, ow)
}

#[test]
fn prunes_native_world_dry_run_and_delete_with_deltas_and_compaction() {
    use horizon_chunk_store::{KIND_CHUNK, KIND_ENTITIES, KIND_PART, KIND_POI, Key, RecordStore};
    let (dir, ow) = native_world("native-prune");
    let world = dir.join("world");
    let store_dir = ow.join(NATIVE_STORE);
    let r2_before = fs::read(store_dir.join("r.2.0.sr")).unwrap();
    let r5_before = fs::read(store_dir.join("r.5.5.sr")).unwrap();
    let commit_before = fs::read(store_dir.join("commit.sec")).unwrap();

    // Dry run writes nothing and estimates deletions accurately.
    let dry = run(&world, &settings(4), false, 2).unwrap();
    assert_eq!(fs::read(store_dir.join("r.2.0.sr")).unwrap(), r2_before);
    assert_eq!(fs::read(store_dir.join("r.5.5.sr")).unwrap(), r5_before);
    assert_eq!(
        fs::read(store_dir.join("commit.sec")).unwrap(),
        commit_before
    );
    assert!(!world.join("session.lock").exists());
    assert!(
        dry.summary
            .contains("Would delete (dry run) 3 of 17 chunks"),
        "{}",
        dry.report
    );

    // Delete prunes the 3 chunks, removes deltas/entities/poi, and compacts .sr files.
    let done = run(&world, &settings(4), true, 2).unwrap();
    assert!(
        done.summary.starts_with("Deleted 3 of 17 chunks"),
        "{}",
        done.report
    );

    let r2_after = fs::metadata(store_dir.join("r.2.0.sr")).unwrap().len();
    let r5_after = fs::metadata(store_dir.join("r.5.5.sr")).unwrap().len();
    assert!(r2_after < r2_before.len() as u64, "r.2.0.sr should compact");
    assert!(r5_after < r5_before.len() as u64, "r.5.5.sr should shrink");
    assert_eq!(
        r5_after,
        horizon_chunk_store::sector::format::HEADER_BYTES + 256,
        "emptied native region should truncate down to header + 1 index unit"
    );

    let store = native_open(&store_dir, true);
    // Pruned chunks and all companion records are gone.
    for kind in [KIND_CHUNK, KIND_PART, KIND_ENTITIES, KIND_POI] {
        assert!(store.read(Key::new(kind, 82, 5)).unwrap().is_none());
    }
    assert!(store.read(Key::chunk(86, 5)).unwrap().is_none());
    assert!(store.read(Key::chunk(170, 170)).unwrap().is_none());
    assert!(
        store
            .read(Key::new(KIND_ENTITIES, 170, 170))
            .unwrap()
            .is_none()
    );
    // Kept chunks remain intact (inhabited, delta-inhabited, stale-delta, unreadable, ring, spawn).
    assert!(store.read(Key::chunk(70, 5)).unwrap().is_some());
    assert!(
        store
            .read(Key::new(KIND_ENTITIES, 70, 5))
            .unwrap()
            .is_some()
    );
    assert!(store.read(Key::chunk(75, 5)).unwrap().is_some());
    assert!(store.read(Key::new(KIND_PART, 75, 5)).unwrap().is_some());
    assert!(store.read(Key::chunk(78, 5)).unwrap().is_some());
    assert!(store.read(Key::chunk(90, 5)).unwrap().is_some());
    assert!(store.read(Key::chunk(89, 5)).unwrap().is_some());
    assert!(store.read(Key::chunk(0, 0)).unwrap().is_some());
    drop(store);

    // Second run finds nothing more to delete.
    let again = run(&world, &settings(4), true, 2).unwrap();
    assert!(
        again.summary.starts_with("Deleted 0 of 14 chunks"),
        "{}",
        again.report
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn native_prune_reads_spawn_from_level_horizon_dat_not_guard() {
    use horizon_chunk_store::{Key, RecordStore};
    let dir = temp("native-spawn-guard");
    let world = dir.join("world");
    let store_dir = world
        .join("dimensions/minecraft/overworld")
        .join(NATIVE_STORE);
    fs::create_dir_all(&store_dir).unwrap();
    // Real spawn is at block (1600, 0) -> chunk (100, 0); guard level.dat says (0, 0).
    fs::write(world.join("level.dat"), native_level_dat_with_spawn(0, 0)).unwrap();
    fs::write(
        world.join(NATIVE_LEVEL),
        native_level_dat_with_spawn(1600, 0),
    )
    .unwrap();
    let store = native_open(&store_dir, false);
    let c_origin = native_record((0, 0), Some(0), 1, false, 64);
    let c_spawn = native_record((100, 0), Some(0), 2, false, 64);
    store
        .write(&[
            (Key::chunk(0, 0), Some(c_origin.as_slice())),
            (Key::chunk(100, 0), Some(c_spawn.as_slice())),
        ])
        .unwrap();
    store.sync().unwrap();
    store.close().unwrap();

    let done = run(&world, &settings(2), true, 1).unwrap();
    assert!(
        done.summary.starts_with("Deleted 1 of 2 chunks"),
        "{}",
        done.report
    );
    let store = native_open(&store_dir, true);
    assert!(store.read(Key::chunk(0, 0)).unwrap().is_none());
    assert!(store.read(Key::chunk(100, 0)).unwrap().is_some());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn native_prune_keeps_corrupt_delta_and_damaged_region_ring() {
    use horizon_chunk_store::{KIND_PART, Key, RecordStore};
    let dir = temp("native-corrupt");
    let world = dir.join("world");
    let store_dir = world
        .join("dimensions/minecraft/overworld")
        .join(NATIVE_STORE);
    fs::create_dir_all(&store_dir).unwrap();
    fs::write(world.join(NATIVE_LEVEL), native_level_dat_with_spawn(0, 0)).unwrap();

    let store = native_open(&store_dir, false);
    // Chunk (40, 5) has 0-tick base + corrupt delta -> must be kept as unreadable.
    let base = native_record((40, 5), Some(0), 10, false, 64);
    let corrupt_delta = vec![0x40, 0xff, 0xff];
    // Chunk (63, 5) sits in r.1.0 right next to damaged region r.2.0 (chunk (64, 5)).
    let border = native_record((63, 5), Some(0), 11, false, 64);
    let far = native_record((50, 5), Some(0), 12, false, 64);
    let damaged_target = native_record((64, 5), Some(0), 13, false, 64);
    store
        .write(&[
            (Key::chunk(40, 5), Some(base.as_slice())),
            (Key::new(KIND_PART, 40, 5), Some(corrupt_delta.as_slice())),
            (Key::chunk(63, 5), Some(border.as_slice())),
            (Key::chunk(50, 5), Some(far.as_slice())),
            (Key::chunk(64, 5), Some(damaged_target.as_slice())),
        ])
        .unwrap();
    store.sync().unwrap();
    store.close().unwrap();
    drop(store);

    // Corrupt r.2.0.sr header completely so it fails to load.
    let r2 = store_dir.join("r.2.0.sr");
    let broken_bytes = vec![0u8; 4096];
    fs::write(&r2, &broken_bytes).unwrap();

    let done = run(&world, &settings(0), true, 1).unwrap();
    assert!(
        done.summary.contains("1 left as they were"),
        "{}",
        done.report
    );
    assert!(done.summary.contains("1 errors"), "{}", done.report);
    assert_eq!(fs::read(&r2).unwrap(), broken_bytes);

    let store = native_open(&store_dir, true);
    assert!(
        store.read(Key::chunk(40, 5)).unwrap().is_some(),
        "corrupt delta kept"
    );
    assert!(
        store.read(Key::chunk(63, 5)).unwrap().is_some(),
        "ring of damaged region kept"
    );
    assert!(
        store.read(Key::chunk(50, 5)).unwrap().is_none(),
        "unrelated chunk pruned"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn native_prune_refuses_open_world_conversion_journal_and_mixed_storage() {
    let (dir, ow) = native_world("native-guards");
    let world = dir.join("world");

    // Open world: both dry-run and delete refuse when session.lock is held.
    let session = SessionLock::acquire(&world).unwrap();
    assert!(matches!(run(&world, &settings(0), false, 1), Err(e) if e.contains("already open")));
    assert!(matches!(run(&world, &settings(0), true, 1), Err(e) if e.contains("already open")));
    drop(session);

    // Per-dimension conversion journal blocks both dry-run and delete.
    let dim_journal = ow.join(".chunk-convert-to-anvil");
    fs::write(&dim_journal, b"anvil").unwrap();
    assert!(run(&world, &settings(0), false, 1).is_err());
    assert!(run(&world, &settings(0), true, 1).is_err());
    fs::remove_file(&dim_journal).unwrap();

    // Mixed Anvil/native folder blocks both dry-run and delete.
    let mixed = ow.join("region");
    fs::create_dir_all(&mixed).unwrap();
    assert!(
        matches!(run(&world, &settings(0), false, 1), Err(e) if e.contains("mixed Anvil and native"))
    );
    fs::remove_dir_all(&mixed).unwrap();

    // Nested custom dimension and dimension named chunks.horizon both prune cleanly.
    let nested_store = world
        .join("dimensions/my_mod/chunks.horizon")
        .join(NATIVE_STORE);
    fs::create_dir_all(&nested_store).unwrap();
    let store = native_open(&nested_store, false);
    let rec = native_record((20, 20), Some(0), 1, false, 64);
    use horizon_chunk_store::{Key, RecordStore};
    store
        .write(&[(Key::chunk(20, 20), Some(rec.as_slice()))])
        .unwrap();
    store.sync().unwrap();
    store.close().unwrap();

    let done = run(&world, &settings(4), true, 1).unwrap();
    assert!(
        done.report.contains("my_mod:chunks.horizon"),
        "{}",
        done.report
    );
    let reopened = native_open(&nested_store, true);
    assert!(
        reopened
            .keys(horizon_chunk_store::KIND_CHUNK)
            .unwrap()
            .is_empty()
    );

    // Unclean SectorStore (missing clean commit): dry-run refuses without touching it,
    // while delete recovers it cleanly and prunes.
    let unclean_dir = temp("native-unclean");
    let unclean_world = unclean_dir.join("world");
    let unclean_store = unclean_world
        .join("dimensions/minecraft/overworld")
        .join(NATIVE_STORE);
    fs::create_dir_all(&unclean_store).unwrap();
    fs::write(
        unclean_world.join(NATIVE_LEVEL),
        native_level_dat_with_spawn(0, 0),
    )
    .unwrap();
    {
        let store = native_open(&unclean_store, false);
        let rec = native_record((50, 50), Some(0), 1, false, 64);
        store
            .write(&[(Key::chunk(50, 50), Some(rec.as_slice()))])
            .unwrap();
        store.sync().unwrap();
        // Simulate an unclean crash by removing commit.sec after closing.
        store.close().unwrap();
    }
    fs::remove_file(unclean_store.join("commit.sec")).unwrap();
    assert!(run(&unclean_world, &settings(0), false, 1).is_err());
    assert!(
        !unclean_store.join("commit.sec").exists(),
        "dry-run must not modify unclean store"
    );
    let recovered = run(&unclean_world, &settings(0), true, 1).unwrap();
    assert!(
        recovered.summary.starts_with("Deleted 1 of 1 chunks"),
        "{}",
        recovered.report
    );
    assert!(unclean_store.join("commit.sec").is_file());
    let _ = fs::remove_dir_all(unclean_dir);
    let _ = fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn native_prune_rejects_symlinked_commit_and_supports_read_only_dry_run() {
    use horizon_chunk_store::{Key, RecordStore};
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = temp("native-symlink-ro");
    let world = dir.join("world");
    let store_dir = world
        .join("dimensions/minecraft/overworld")
        .join(NATIVE_STORE);
    fs::create_dir_all(&store_dir).unwrap();
    fs::write(world.join(NATIVE_LEVEL), native_level_dat_with_spawn(0, 0)).unwrap();

    let store = native_open(&store_dir, false);
    let rec = native_record((40, 5), Some(0), 1, false, 1024);
    store
        .write(&[(Key::chunk(40, 5), Some(rec.as_slice()))])
        .unwrap();
    store.sync().unwrap();
    store.close().unwrap();
    drop(store);

    // Dry-run succeeds even when store files have no write permission.
    let r_path = store_dir.join("r.1.0.sr");
    let commit_path = store_dir.join("commit.sec");
    fs::set_permissions(&r_path, fs::Permissions::from_mode(0o444)).unwrap();
    fs::set_permissions(&commit_path, fs::Permissions::from_mode(0o444)).unwrap();
    let dry = run(&world, &settings(0), false, 1).unwrap();
    assert!(
        dry.summary.contains("Would delete (dry run) 1 of 1 chunks"),
        "{}",
        dry.report
    );
    fs::set_permissions(&r_path, fs::Permissions::from_mode(0o644)).unwrap();
    fs::set_permissions(&commit_path, fs::Permissions::from_mode(0o644)).unwrap();

    // Symlinked commit.sec pointing outside the store is rejected without touching target.
    let external = dir.join("external.bin");
    let sentinel = vec![0x42u8; 46];
    fs::write(&external, &sentinel).unwrap();
    fs::remove_file(&commit_path).unwrap();
    symlink(&external, &commit_path).unwrap();
    for delete in [false, true] {
        let Err(err) = run(&world, &settings(0), delete, 1) else {
            panic!("symlinked commit.sec must be refused");
        };
        assert!(err.contains("symlink inside native store"), "{err}");
    }
    assert_eq!(fs::read(&external).unwrap(), sentinel);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn native_prune_keeps_header_mismatched_chunk_and_handles_special_dimension_names() {
    use horizon_chunk_store::{KIND_ENTITIES, Key, RecordStore};

    let dir = temp("native-review-edge-cases");
    let world = dir.join("world");
    let store_dir = world
        .join("dimensions/minecraft/overworld")
        .join(NATIVE_STORE);
    fs::create_dir_all(&store_dir).unwrap();
    fs::write(world.join(NATIVE_LEVEL), native_level_dat_with_spawn(0, 0)).unwrap();

    // Build a native record whose header claims (99, 99) while NBT xPos/zPos say (80, 5).
    let mut mismatched = native_record((80, 5), Some(0), 10, false, 64);
    // Header x is at payload offset 2 (record offset 3), z at record offset 7.
    mismatched[3..7].copy_from_slice(&99i32.to_le_bytes());
    mismatched[7..11].copy_from_slice(&99i32.to_le_bytes());
    let len = mismatched.len();
    let sum = xxhash_rust::xxh3::xxh3_64(&mismatched[..len - 8]);
    mismatched[len - 8..].copy_from_slice(&sum.to_le_bytes());

    let neighbor = native_record((81, 5), Some(0), 11, false, 64);
    let pruned_terrain = native_record((110, 5), Some(0), 12, false, 16_384);
    let retained_entity = native_nbt_record((111, 5), Some(0));

    let store = native_open(&store_dir, false);
    store
        .write(&[
            (Key::chunk(80, 5), Some(mismatched.as_slice())),
            (Key::chunk(81, 5), Some(neighbor.as_slice())),
            (Key::chunk(110, 5), Some(pruned_terrain.as_slice())),
            (
                Key::new(KIND_ENTITIES, 111, 5),
                Some(retained_entity.as_slice()),
            ),
        ])
        .unwrap();
    store.sync().unwrap();
    store.close().unwrap();

    // Dimensions named `my_mod:region` and `my_mod:outer/poi` are valid native dimensions.
    for dim_path in ["dimensions/my_mod/region", "dimensions/my_mod/outer/poi"] {
        let dim_store = world.join(dim_path).join(NATIVE_STORE);
        fs::create_dir_all(&dim_store).unwrap();
        let s = native_open(&dim_store, false);
        let rec = native_record((20, 20), Some(0), 1, false, 64);
        s.write(&[(Key::chunk(20, 20), Some(rec.as_slice()))])
            .unwrap();
        s.sync().unwrap();
        s.close().unwrap();
    }

    let done = run(&world, &settings(0), true, 1).unwrap();
    assert!(done.report.contains("my_mod:region"), "{}", done.report);
    assert!(done.report.contains("my_mod:outer/poi"), "{}", done.report);
    // r.3.0 (chunk (110, 5)) still has entity at (111, 5), so overworld emptied == 0
    // while the two custom dimensions each emptied 1 file -> total 2 files emptied.
    assert!(done.summary.contains("2 files emptied"), "{}", done.report);

    let store = native_open(&store_dir, true);
    assert!(
        store.read(Key::chunk(80, 5)).unwrap().is_some(),
        "header-mismatched chunk kept"
    );
    assert!(
        store.read(Key::chunk(81, 5)).unwrap().is_some(),
        "ring neighbor kept"
    );
    assert!(
        store.read(Key::chunk(110, 5)).unwrap().is_none(),
        "pruned chunk gone"
    );
    assert!(
        store
            .read(Key::new(KIND_ENTITIES, 111, 5))
            .unwrap()
            .is_some(),
        "unrelated companion entity kept"
    );
    drop(store);

    // Retry compaction reclaims uncompacted holes even when 0 new chunks are pruned.
    let uncompacted = native_open(&store_dir, false);
    let big = native_record((140, 5), Some(0), 20, false, 32_768);
    uncompacted
        .write(&[(Key::chunk(140, 5), Some(big.as_slice()))])
        .unwrap();
    uncompacted.sync().unwrap();
    uncompacted.write(&[(Key::chunk(140, 5), None)]).unwrap();
    uncompacted.sync().unwrap();
    uncompacted.close().unwrap();
    drop(uncompacted);
    let before_retry = fs::metadata(store_dir.join("r.4.0.sr")).unwrap().len();
    assert!(before_retry > 16_384);
    let retry = run(&world, &settings(0), true, 1).unwrap();
    assert!(
        retry.summary.starts_with("Deleted 0 of "),
        "{}",
        retry.report
    );
    let after_retry = fs::metadata(store_dir.join("r.4.0.sr")).unwrap().len();
    assert_eq!(
        after_retry,
        horizon_chunk_store::sector::format::HEADER_BYTES + 256,
        "retry delete run compacts leftover uncompacted region"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn recovery_covers_anvil_dimension_named_region() {
    for rel in [
        "dimensions/example/region",
        "dimensions/example/foo/chunks.anvil.backup",
        "dimensions/example/foo/chunks.horizon.backup",
    ] {
        let dir = temp("recover-named-region");
        let world = dir.join("world");
        let dim = world.join(rel);
        super::tests::write_region(
            &dim.join("region/r.2.0.mca"),
            &[
                (
                    (70, 5),
                    super::tests::chunk((70, 5), Some(50_000), 64, false),
                ),
                ((85, 5), super::tests::chunk((85, 5), Some(0), 64, false)),
            ],
        );
        super::tests::write_region(
            &dim.join("entities/r.2.0.mca"),
            &[((70, 5), super::tests::chunk((70, 5), Some(0), 16, false))],
        );
        super::tests::write_region(
            &dim.join("poi/r.2.0.mca"),
            &[((85, 5), super::tests::chunk((85, 5), Some(0), 16, false))],
        );
        let before = super::tests::region_snapshot(&dim);
        super::tests::interrupted_transaction(&dim, 8);
        assert!(dim.join(STAGING).join("journal.json").is_file());
        recover(&world).unwrap();
        assert!(
            !dim.join(STAGING).exists(),
            "pending prune in {rel} must recover"
        );
        assert_eq!(super::tests::region_snapshot(&dim), before);
        let _ = fs::remove_dir_all(dir);
    }
}
