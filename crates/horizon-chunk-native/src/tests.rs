use super::*;
use horizon_assets::resource_source::ResourceRoot;
use horizon_chunk_store::sim::{Crash, FaultPlan, Op, Rng, SimVfs};
use horizon_client_lib::{
    biome::Biomes,
    block_entities::BlockEntities,
    chunk::{Chunk, SavedProto, set_block_states},
    containers::BlockEntity,
    items::ItemStack,
    save::{self, SaveDir},
};
use horizon_core::{
    nbt::{Limits, Tag, write_named},
    provenance::StackId,
};
use horizon_world::registry::BlockRegistry;
use std::{
    fs,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

mod probe;
use probe::Probe;

const SHAPE: LevelShape = LevelShape::OVERWORLD;
const TARGET: Position = (-2, 3);
const ANCHOR: Position = (-3, 3);
const DELETED: Position = (-4, 3);

fn root() -> &'static Path {
    Path::new("world/chunks.horizon")
}

fn context() -> BackendContext<'static> {
    static TABLES: OnceLock<(BlockRegistry, Arc<Biomes>)> = OnceLock::new();
    let (registry, biomes) = TABLES.get_or_init(|| {
        let facts = br#"{"states":[
            ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
            ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}],
            ["minecraft:chest",false,false,"",{"id":"minecraft:chest"}]
        ],"defaults":{"minecraft:air":0,"minecraft:stone":1,"minecraft:chest":2}}"#;
        let (registry, _) = BlockRegistry::from_facts_json_bytes(facts).unwrap();
        set_block_states(registry.len());
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("data/minecraft/worldgen/biome");
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("plains.json"), "{}").unwrap();
        let resources = ResourceRoot::directory(directory.path().to_path_buf());
        (
            registry,
            Arc::new(Biomes::load_for_server(&resources).unwrap()),
        )
    });
    BackendContext {
        registry,
        biomes,
        tables: None,
        shape: SHAPE,
    }
}

fn chunk((x, z): Position, seed: u64) -> Chunk {
    context();
    let mut chunk = Chunk::with_layout(x, z, SHAPE.column());
    let mut random = Rng::new(seed);
    for section in &mut chunk.sections {
        let blocks = &mut Arc::make_mut(section).blocks;
        for index in 0..4096 {
            blocks.set(index, (random.next_u64() & 1) as u32);
        }
    }
    change(&mut chunk, seed as i64);
    chunk
}

fn change(chunk: &mut Chunk, time: i64) {
    let first = chunk.min_y();
    let old = chunk.block(0, first, 0).0;
    chunk.set(0, first, 0, old ^ 1);
    Arc::make_mut(chunk.saved.get_or_insert_with(Default::default)).last_update = time;
}

fn open(vfs: Arc<dyn Vfs>) -> NativeBackend {
    NativeBackend::open(vfs, root(), SHAPE).unwrap()
}

fn write_chunk(backend: &dyn Backend, chunk: &Chunk) -> Result<()> {
    backend.write(
        "region",
        &[(
            (chunk.x, chunk.z),
            BackendRecord::Chunk(chunk, context(), None),
        )],
    )
}

fn part((x, z): Position) -> Key {
    Key::new(KIND_PART, x, z)
}

fn pair_with_delta(backend: &NativeBackend, position: Position, seed: u64) -> Chunk {
    let mut chunk = chunk(position, seed);
    write_chunk(backend, &chunk).unwrap();
    change(&mut chunk, 2);
    write_chunk(backend, &chunk).unwrap();
    assert!(
        backend.store.contains_key(part(position)).unwrap(),
        "wanted a delta"
    );
    chunk
}

fn proto(chunk: Chunk) -> NamedTag {
    let context = context();
    save::encode_proto(
        &SavedProto {
            column: chunk,
            decorated: true,
            block_entities: Vec::new(),
            entities: Vec::new(),
        },
        context.registry,
        context.biomes,
        context.tables,
        context.shape,
    )
}

fn export(chunk: &Chunk) -> NamedTag {
    let context = context();
    save::encode_with(
        chunk,
        context.registry,
        context.biomes,
        context.tables,
        context.shape,
    )
}

fn bytes(tag: &NamedTag) -> Vec<u8> {
    write_named(tag, Limits::saved()).unwrap()
}

#[derive(Debug, PartialEq, Eq)]
enum Export {
    Native(Vec<u8>),
    Tag(Vec<u8>),
    Missing,
}

fn read(backend: &dyn Backend, (x, z): Position) -> Export {
    match backend.load_chunk(x, z, &context()).unwrap() {
        Some(BackendChunk::Chunk(chunk)) => Export::Native(bytes(&export(&chunk))),
        Some(BackendChunk::Tag(tag)) => Export::Tag(bytes(&tag)),
        None => Export::Missing,
    }
}

fn read_tag_at(backend: &dyn Backend, (x, z): Position) -> Option<Vec<u8>> {
    backend
        .read_tag("region", x, z)
        .unwrap()
        .as_ref()
        .map(bytes)
}

#[test]
fn factory_selects_native_only_for_empty_or_existing_native_dimensions() {
    let directory = tempfile::tempdir().unwrap();
    let anvil = factory(NewWorlds::Anvil);
    let native = factory(NewWorlds::Native);
    let dimension = directory.path().join("new");
    assert!(anvil(&dimension, SHAPE).unwrap().is_none());
    assert!(!dimension.exists());
    assert!(native(&dimension, SHAPE).unwrap().is_some());
    assert!(anvil(&dimension, SHAPE).unwrap().is_some());
    for folder in ["region", "entities", "poi"] {
        let dimension = directory.path().join(folder);
        let records = dimension.join(folder);
        fs::create_dir_all(&records).unwrap();
        fs::write(records.join("r.0.0.mca"), []).unwrap();
        assert!(native(&dimension, SHAPE).unwrap().is_none());
        assert!(!dimension.join(STORE_DIR).exists());
        fs::create_dir(dimension.join(STORE_DIR)).unwrap();
        assert!(native(&dimension, SHAPE).is_err());
        assert!(anvil(&dimension, SHAPE).is_err());
    }
    let dimension = directory.path().join("invalid");
    fs::create_dir(&dimension).unwrap();
    fs::write(dimension.join(STORE_DIR), []).unwrap();
    assert!(anvil(&dimension, SHAPE).is_err());
}

#[test]
fn canonical_paths_share_one_backend_and_reopen_after_drop() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("dimension");
    let native = factory(NewWorlds::Native);
    let existing = factory(NewWorlds::Anvil);
    let first = native(&root, SHAPE).unwrap().unwrap();
    let second = existing(&root.join("../dimension"), SHAPE)
        .unwrap()
        .unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert!(existing(&root, LevelShape::NETHER).is_err());
    let weak = Arc::downgrade(&first);
    drop(first);
    drop(second);
    assert!(weak.upgrade().is_none());
    assert!(existing(&root, SHAPE).unwrap().is_some());
}

#[test]
fn second_open_refuses_a_failed_backend() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("dimension");
    let native = factory(NewWorlds::Native);
    let existing = factory(NewWorlds::Anvil);
    let first = native(&root, SHAPE).unwrap().unwrap();
    let obstruction = root.join(STORE_DIR).join("r.0.0.sr");
    fs::create_dir(&obstruction).unwrap();
    let tag = NamedTag {
        name: "".into(),
        tag: Tag::Int(1),
    };
    assert!(
        first
            .write("entities", &[((0, 0), BackendRecord::Tag(&tag))])
            .is_err()
    );
    let error = existing(&root, SHAPE)
        .err()
        .expect("second handle should not reuse a failed backend");
    assert!(error.to_string().contains("close all dimension handles"));
    drop(first);
    fs::remove_dir(&obstruction).unwrap();
    let reopened = existing(&root, SHAPE).unwrap().unwrap();
    reopened
        .write("entities", &[((0, 0), BackendRecord::Tag(&tag))])
        .unwrap();
}

#[test]
fn savedir_round_trip_and_simultaneous_open() {
    assert!(install(NewWorlds::Native));
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("dimension");
    let expected = Arc::new(chunk(TARGET, 1));
    let mut second = chunk(ANCHOR, 2);
    change(&mut second, 23);
    let second = Arc::new(second);
    let context = context();
    let biomes = Arc::new(context.biomes.clone());
    let load = |directory: &SaveDir, expected: &Chunk| {
        let actual = directory
            .load(expected.x, expected.z, context.registry, &biomes)
            .unwrap();
        assert_eq!(bytes(&export(&actual)), bytes(&export(expected)));
    };
    {
        let first = SaveDir::new(root.clone(), SHAPE);
        let other = SaveDir::new(root.join("."), SHAPE);
        first
            .save_later(&[Arc::clone(&expected)], context.registry, &biomes)
            .unwrap();
        first.flush().unwrap();
        load(&other, &expected);
        other
            .save_later(&[Arc::clone(&second)], context.registry, &biomes)
            .unwrap();
        other.flush().unwrap();
        load(&first, &second);
    }
    assert!(root.join(STORE_DIR).is_dir());
    assert!(!root.join("region").exists());
    let reopened = SaveDir::new(root, SHAPE);
    load(&reopened, &expected);
    load(&reopened, &second);
}

#[test]
fn replacements_remove_delta_and_route_native_deleted_and_proto_reads() {
    let backend = open(Arc::new(SimVfs::new()));
    let initial = pair_with_delta(&backend, TARGET, 1);
    assert_eq!(
        read(&backend, TARGET),
        Export::Native(bytes(&export(&initial)))
    );
    assert_eq!(
        backend
            .read_tag("region", TARGET.0, TARGET.1)
            .unwrap()
            .unwrap()
            .tag
            .get("LastUpdate"),
        Some(&Tag::Long(2))
    );

    let mut replacement = chunk(TARGET, 3);
    write_chunk(&backend, &replacement).unwrap();
    assert!(!backend.store.contains_key(part(TARGET)).unwrap());
    assert_eq!(
        read(&backend, TARGET),
        Export::Native(bytes(&export(&replacement)))
    );
    let expected_rest = save::encode_rest(
        &replacement,
        context().registry,
        context().biomes,
        None,
        SHAPE,
    );
    assert_eq!(read_tag_at(&backend, TARGET), Some(bytes(&expected_rest)));

    let Some(BackendChunk::Chunk(loaded)) =
        backend.load_chunk(TARGET.0, TARGET.1, &context()).unwrap()
    else {
        panic!("expected native chunk")
    };
    replacement = *loaded;
    change(&mut replacement, 4);
    write_chunk(&backend, &replacement).unwrap();
    assert!(backend.store.contains_key(part(TARGET)).unwrap());
    assert_eq!(
        read(&backend, TARGET),
        Export::Native(bytes(&export(&replacement)))
    );
    backend
        .write("region", &[(TARGET, BackendRecord::Delete)])
        .unwrap();
    assert!(backend.store.contains_key(part(TARGET)).unwrap());
    assert_eq!(read(&backend, TARGET), Export::Missing);
    assert_eq!(read_tag_at(&backend, TARGET), None);

    pair_with_delta(&backend, TARGET, 5);
    let tag = proto(chunk(TARGET, 6));
    backend
        .write("region", &[(TARGET, BackendRecord::Tag(&tag))])
        .unwrap();
    assert!(backend.store.contains_key(part(TARGET)).unwrap());
    assert_eq!(read(&backend, TARGET), Export::Tag(bytes(&tag)));
    assert_eq!(read_tag_at(&backend, TARGET), Some(bytes(&tag)));
    backend
        .write("poi", &[(ANCHOR, BackendRecord::Tag(&tag))])
        .unwrap();
    assert!(!backend.store.contains_key(part(TARGET)).unwrap());
}

#[test]
fn region_listing_uses_one_index_and_only_lists_base_records() {
    let probe = Arc::new(Probe::default());
    let backend = open(probe.clone());
    pair_with_delta(&backend, TARGET, 1);
    write_chunk(&backend, &chunk((0, 0), 2)).unwrap();
    backend
        .write(
            "poi",
            &[(ANCHOR, BackendRecord::Tag(&proto(chunk(ANCHOR, 3))))],
        )
        .unwrap();
    let lists = probe.lists.load(Ordering::Relaxed);
    assert_eq!(backend.region_chunks(-1, 0).unwrap(), [TARGET]);
    assert_eq!(backend.region_chunks(0, 0).unwrap(), [(0, 0)]);
    assert!(backend.region_chunks(7, 7).unwrap().is_empty());
    assert_eq!(probe.lists.load(Ordering::Relaxed), lists);
}

#[test]
fn unrelated_reads_and_listing_finish_during_sync_while_same_position_waits() {
    let probe = Arc::new(Probe::default());
    let backend = open(probe.clone());
    let mut target = pair_with_delta(&backend, TARGET, 1);
    let anchor_position = (TARGET.0 + 1, TARGET.1);
    let anchor = chunk(anchor_position, 2);
    write_chunk(&backend, &anchor).unwrap();
    change(&mut target, 3);
    let (at_sync, syncing) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    probe.on_next_sync(move || {
        if at_sync.send(()).is_ok() {
            let _ = wait.recv();
        }
    });
    let reference = &backend;
    let target = &target;
    let anchor = &anchor;
    thread::scope(move |scope| {
        let resume = resume;
        let write = scope.spawn(move || write_chunk(reference, target).unwrap());
        syncing.recv_timeout(Duration::from_secs(10)).unwrap();
        let (same_tx, same) = mpsc::channel();
        let (other_tx, other) = mpsc::channel();
        let (list_tx, list) = mpsc::channel();
        let (waiting_tx, waiting) = mpsc::channel();
        reference.positions.observe_wait(TARGET, waiting_tx);
        scope.spawn(move || same_tx.send(read(reference, TARGET)).unwrap());
        scope.spawn(move || other_tx.send(read(reference, anchor_position)).unwrap());
        scope.spawn(move || {
            let _ = list_tx.send(reference.region_chunks(-1, 0).unwrap());
        });
        let waited = waiting.recv_timeout(Duration::from_secs(5));
        let begin = Instant::now();
        let other = other.recv_timeout(Duration::from_secs(2));
        let listed = list.recv_timeout(Duration::from_secs(2));
        let elapsed = begin.elapsed();
        let same_blocked = matches!(same.try_recv(), Err(mpsc::TryRecvError::Empty));
        resume.send(()).unwrap();
        write.join().unwrap();
        waited.unwrap();
        assert_eq!(other.unwrap(), Export::Native(bytes(&export(anchor))));
        assert_eq!(listed.unwrap(), [TARGET, anchor_position]);
        assert!(same_blocked, "same-position load escaped before durability");
        assert_eq!(same.recv().unwrap(), Export::Native(bytes(&export(target))));
        eprintln!("Unrelated load completed during paused sync in {elapsed:?}");
    });
}

#[test]
fn write_and_sync_faults_latch_and_reopen_on_the_durable_base() {
    for op in [Op::Write, Op::Sync] {
        let vfs = Arc::new(SimVfs::new());
        let backend = open(vfs.clone());
        let target = pair_with_delta(&backend, TARGET, 1);
        let expected = Export::Native(bytes(&export(&target)));
        vfs.set_faults(FaultPlan {
            ops: op.bit(),
            nth: 1,
            repeat: 1,
            sync_lands: 0,
            ..FaultPlan::NONE
        });
        assert!(
            backend
                .write("region", &[(TARGET, BackendRecord::Delete)])
                .is_err()
        );
        assert_eq!(vfs.faults_injected(), 1);
        vfs.set_faults(FaultPlan::NONE);
        assert!(write_chunk(&backend, &target).is_err());
        assert!(backend.load_chunk(TARGET.0, TARGET.1, &context()).is_err());
        assert!(backend.read_tag("region", TARGET.0, TARGET.1).is_err());
        assert!(backend.region_chunks(-1, 0).is_err());
        let mut tracker = backend.tracker.lock().unwrap();
        let record = tracker.encode(&target, None, &context()).unwrap().record;
        assert!(
            matches!(record, SaveRecord::Full(_)),
            "failed backend retained its baseline"
        );
        drop(tracker);
        drop(backend);
        assert_eq!(read(&open(vfs), TARGET), expected);
    }
}

#[test]
fn batches_reclaim_space_without_an_explicit_maintenance_call() {
    let vfs = Arc::new(SimVfs::new());
    let backend = open(vfs.clone());
    let mut random = Rng::new(29);
    let large = NamedTag {
        name: "".into(),
        tag: Tag::ByteArray((0..65_536).map(|_| random.next_u64() as u8).collect()),
    };
    let records: Vec<_> = (0..8)
        .map(|x| ((x, 0), BackendRecord::Tag(&large)))
        .collect();
    backend.write("entities", &records).unwrap();
    let peak = vfs.used_bytes();
    let deletes: Vec<_> = (1..8).map(|x| ((x, 0), BackendRecord::Delete)).collect();
    backend.write("entities", &deletes).unwrap();
    let small = NamedTag {
        name: "".into(),
        tag: Tag::Int(7),
    };
    for _ in 0..4 {
        backend
            .write("entities", &[((0, 0), BackendRecord::Tag(&small))])
            .unwrap();
    }
    assert!(
        vfs.used_bytes() < peak / 2,
        "{} bytes were not reclaimed from {peak}",
        vfs.used_bytes()
    );
    assert_eq!(
        backend.read_tag("entities", 0, 0).unwrap().unwrap().tag,
        small.tag
    );
}

#[test]
fn maintenance_failure_acknowledges_synced_batch_and_stops_later_operations() {
    let probe = Arc::new(Probe::default());
    let backend = open(probe.clone());
    let mut random = Rng::new(41);
    let large = NamedTag {
        name: "".into(),
        tag: Tag::ByteArray((0..16_384).map(|_| random.next_u64() as u8).collect()),
    };
    backend
        .write(
            "entities",
            &[
                ((0, 0), BackendRecord::Tag(&large)),
                ((1, 0), BackendRecord::Tag(&large)),
            ],
        )
        .unwrap();
    probe.fail_relocations.store(true, Ordering::Relaxed);
    backend
        .write("entities", &[((0, 0), BackendRecord::Delete)])
        .expect("already-synced batch must not fail on post-commit maintenance");
    assert!(backend.read_tag("entities", 1, 0).is_err());
    assert!(
        backend
            .write("entities", &[((2, 0), BackendRecord::Tag(&large))])
            .is_err()
    );
    drop(backend);
    let reopened = open(probe.sim.clone());
    assert!(reopened.read_tag("entities", 0, 0).unwrap().is_none());
    assert_eq!(
        reopened.read_tag("entities", 1, 0).unwrap().unwrap().tag,
        large.tag
    );
}

fn provenance_chest(stack_id: StackId) -> BlockEntity {
    let mut items = vec![None; 27];
    items[0] = Some(ItemStack {
        stack_id,
        item: "minecraft:stone".into(),
        count: 3,
        damage: 0,
        extra: None,
    });
    BlockEntity::Chest(items)
}

fn loaded_stack_id(backend: &NativeBackend) -> u64 {
    let Some(BackendChunk::Chunk(loaded)) =
        backend.load_chunk(TARGET.0, TARGET.1, &context()).unwrap()
    else {
        panic!("expected a native chunk");
    };
    let [(_, BlockEntity::Chest(items))] = loaded.block_entities.as_slice() else {
        panic!("expected one chest");
    };
    items[0].as_ref().unwrap().stack_id.raw()
}

#[test]
fn parallel_native_save_preserves_stack_id() {
    let backend = open(Arc::new(SimVfs::new()));
    let mut snapshot = chunk(TARGET, 1);
    let pos = (TARGET.0 * 16, snapshot.min_y(), TARGET.1 * 16);
    snapshot.set(0, pos.1, 0, 2);
    snapshot
        .block_entities
        .push((pos, provenance_chest(StackId::from_raw(71))));
    let others = [chunk(ANCHOR, 2), chunk(DELETED, 3), chunk((-5, 3), 4)];
    let records: Vec<_> = std::iter::once(&snapshot)
        .chain(&others)
        .map(|chunk| {
            (
                (chunk.x, chunk.z),
                BackendRecord::Chunk(chunk, context(), None),
            )
        })
        .collect();
    provenance::with_disk_codec(|| backend.write("region", &records)).unwrap();
    assert_eq!(
        provenance::with_disk_codec(|| loaded_stack_id(&backend)),
        71
    );
}

#[test]
fn native_save_persists_stack_id_only_change() {
    let backend = open(Arc::new(SimVfs::new()));
    let mut snapshot = chunk(TARGET, 1);
    let pos = (TARGET.0 * 16, snapshot.min_y(), TARGET.1 * 16);
    snapshot.set(0, pos.1, 0, 2);
    let mut entities = BlockEntities::default();
    entities.insert(pos, provenance_chest(StackId::from_raw(71)));
    let revision = entities.revision(&pos);
    snapshot
        .set_revised_block_entities(vec![(pos, entities.get(&pos).unwrap().clone())], [revision]);

    provenance::with_disk_codec(|| {
        write_chunk(&backend, &snapshot).unwrap();
        write_chunk(&backend, &snapshot).unwrap();
        assert_eq!(loaded_stack_id(&backend), 71);
        let mut updated = snapshot.clone();
        updated.set_revised_block_entities(
            vec![(pos, provenance_chest(StackId::from_raw(83)))],
            [revision],
        );
        write_chunk(&backend, &updated).unwrap();
        assert_eq!(loaded_stack_id(&backend), 83);
    });
}

#[test]
fn block_entity_cache_does_not_reuse_a_tag_from_another_level_store() {
    let backend = open(Arc::new(SimVfs::new()));
    let mut snapshot = chunk(TARGET, 1);
    let y = snapshot.min_y();
    snapshot.set(0, y, 0, 2);
    let pos = (TARGET.0 * 16, y, TARGET.1 * 16);
    let entity = |count| {
        let mut items = vec![None; 27];
        items[0] = Some(ItemStack {
            stack_id: Default::default(),
            item: "minecraft:stone".into(),
            count,
            damage: 0,
            extra: None,
        });
        BlockEntity::Chest(items)
    };
    let mut old_store = BlockEntities::default();
    old_store.insert(pos, entity(3));
    let first = old_store.revision(&pos);
    snapshot.set_revised_block_entities(vec![(pos, old_store.get(&pos).unwrap().clone())], [first]);
    for _ in 0..3 {
        write_chunk(&backend, &snapshot).unwrap();
    }
    let old = read_tag_at(&backend, TARGET);
    drop(old_store);
    let mut new_store = BlockEntities::default();
    new_store.insert(pos, entity(9));
    let second = new_store.revision(&pos);
    assert_ne!(first, second);
    snapshot
        .set_revised_block_entities(vec![(pos, new_store.get(&pos).unwrap().clone())], [second]);
    write_chunk(&backend, &snapshot).unwrap();
    assert_ne!(old, read_tag_at(&backend, TARGET));
    assert_eq!(
        read(&backend, TARGET),
        Export::Native(bytes(&export(&snapshot)))
    );
}

#[test]
fn acknowledged_replacement_does_not_depend_on_an_obsolete_part_after_power_loss() {
    for variant in 0..3 {
        let vfs = Arc::new(SimVfs::new());
        let backend = open(vfs.clone());
        pair_with_delta(&backend, TARGET, 1);
        let replacement = chunk(TARGET, 3);
        let tag = proto(replacement.clone());
        let (record, expected, rest) = match variant {
            0 => (
                BackendRecord::Chunk(&replacement, context(), None),
                Export::Native(bytes(&export(&replacement))),
                Some(bytes(&save::encode_rest(
                    &replacement,
                    context().registry,
                    context().biomes,
                    None,
                    SHAPE,
                ))),
            ),
            1 => (BackendRecord::Delete, Export::Missing, None),
            _ => (
                BackendRecord::Tag(&tag),
                Export::Tag(bytes(&tag)),
                Some(bytes(&tag)),
            ),
        };
        backend.write("region", &[(TARGET, record)]).unwrap();
        vfs.lose_power_after(0);
        drop(backend);
        let recovered = open(Arc::new(vfs.crash(Crash::LoseAll, &mut Rng::new(variant))));
        assert_eq!(
            recovered.store.contains_key(part(TARGET)).unwrap(),
            variant != 0
        );
        assert_eq!(read(&recovered, TARGET), expected);
        assert_eq!(read_tag_at(&recovered, TARGET), rest);
        write_chunk(&recovered, &replacement).unwrap();
        recovered
            .write("poi", &[(ANCHOR, BackendRecord::Tag(&tag))])
            .unwrap();
        assert!(!recovered.store.contains_key(part(TARGET)).unwrap());
    }
}

#[test]
#[ignore = "daily"]
fn seeded_power_cuts_preserve_acknowledged_records_and_never_mix_versions() {
    const OFFSETS: u64 = 32;
    const SEEDS: u64 = 4 * 3 * OFFSETS;
    const CLEANUP: Position = (0, 0);
    const HOLE: Position = (1, 0);
    const RELOCATED: Position = (2, 0);
    const INSERTED: Position = (3, 0);
    let anchor = chunk(ANCHOR, 73);
    let anchor_export = Export::Native(bytes(&export(&anchor)));
    let removed = chunk(DELETED, 45);
    let replacement = chunk(TARGET, 91);
    let proto = proto(replacement.clone());
    let mut payload = Rng::new(92);
    let large = NamedTag {
        name: "".into(),
        tag: Tag::ByteArray((0..16_384).map(|_| payload.next_u64() as u8).collect()),
    };
    let large_export = Export::Tag(bytes(&large));
    let inserted = NamedTag {
        name: "".into(),
        tag: Tag::ByteArray((0..16_384).map(|_| payload.next_u64() as u8).collect()),
    };
    let inserted_export = Export::Tag(bytes(&inserted));
    let mut acknowledged = [0; 4];
    let mut interrupted = [0; 4];
    for seed in 0..SEEDS {
        let case = (seed % 4) as usize;
        let mode = [Crash::LoseAll, Crash::KeepAll, Crash::Random][(seed / 4 % 3) as usize];
        let offset = seed / 12;
        let mut random = Rng::new(seed);
        let probe = Arc::new(Probe::default());
        let vfs = &probe.sim;
        let backend = open(probe.clone());
        write_chunk(&backend, &anchor).unwrap();
        write_chunk(&backend, &removed).unwrap();
        backend
            .write("region", &[(DELETED, BackendRecord::Delete)])
            .unwrap();
        let mut target = pair_with_delta(&backend, TARGET, random.next_u64());
        let prior = Export::Native(bytes(&export(&target)));
        change(&mut target, 12);
        let (record, next) = match case {
            0 => (
                BackendRecord::Chunk(&target, context(), None),
                Export::Native(bytes(&export(&target))),
            ),
            1 => (
                BackendRecord::Chunk(&replacement, context(), None),
                Export::Native(bytes(&export(&replacement))),
            ),
            2 => (BackendRecord::Delete, Export::Missing),
            _ => (BackendRecord::Tag(&proto), Export::Tag(bytes(&proto))),
        };
        pair_with_delta(&backend, CLEANUP, random.next_u64());
        backend
            .write(
                "region",
                &[
                    (HOLE, BackendRecord::Tag(&large)),
                    (RELOCATED, BackendRecord::Tag(&large)),
                ],
            )
            .unwrap();
        let syncs = probe.syncs.load(Ordering::Relaxed);
        let relocations = probe.relocations.load(Ordering::Relaxed);
        backend
            .write(
                "region",
                &[
                    (CLEANUP, BackendRecord::Delete),
                    (HOLE, BackendRecord::Delete),
                ],
            )
            .unwrap();
        assert_eq!(
            probe.syncs.load(Ordering::Relaxed),
            syncs + 1,
            "seed {seed}"
        );
        assert!(
            probe.relocations.load(Ordering::Relaxed) > relocations,
            "seed {seed}"
        );
        assert!(
            backend.store.contains_key(part(CLEANUP)).unwrap(),
            "seed {seed}"
        );
        vfs.lose_power_after(offset);
        let success = backend
            .write(
                "region",
                &[(TARGET, record), (INSERTED, BackendRecord::Tag(&inserted))],
            )
            .is_ok();
        if success {
            acknowledged[case] += 1;
        } else {
            assert!(vfs.power_lost(), "unrelated write failure for seed {seed}");
            interrupted[case] += 1;
        }
        vfs.lose_power_after(0);
        drop(backend);
        let replay = open(Arc::new(vfs.crash(mode, &mut random)));
        assert_eq!(read(&replay, ANCHOR), anchor_export, "seed {seed}");
        assert_eq!(read(&replay, DELETED), Export::Missing, "seed {seed}");
        assert_eq!(read(&replay, CLEANUP), Export::Missing, "seed {seed}");
        assert_eq!(read(&replay, HOLE), Export::Missing, "seed {seed}");
        assert_eq!(read(&replay, RELOCATED), large_export, "seed {seed}");
        let added = read(&replay, INSERTED);
        assert!(
            added == inserted_export || (!success && added == Export::Missing),
            "lost or corrupted the inserted record for seed {seed}"
        );
        let loaded = read(&replay, TARGET);
        assert!(
            loaded == next || (!success && loaded == prior),
            "lost acknowledged data or mixed versions for seed {seed}, {mode:?}, offset {offset}"
        );
    }
    assert!(acknowledged.into_iter().all(|count| count > 0));
    assert!(interrupted.into_iter().all(|count| count > 0));
    eprintln!(
        "{SEEDS} cut seeds, {acknowledged:?} acknowledged and {interrupted:?} interrupted by operation"
    );
}
