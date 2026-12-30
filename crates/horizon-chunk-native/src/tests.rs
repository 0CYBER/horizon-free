use super::*;
use horizon_assets::resource_source::ResourceRoot;
use horizon_chunk_store::{
    sector::format::HEADER_BYTES,
    sim::{Crash, FaultPlan, Op, Rng, SimVfs},
    vfs::{RealVfs, SyncMode, read_exact_at},
};
use horizon_client_lib::{
    assets::{Assets, Properties},
    biome::Biomes,
    block_entities::BlockEntities,
    chunk::{Chunk, SavedProto, set_block_states},
    containers::BlockEntity,
    items::ItemStack,
    save::{self, Persistent, SaveDir},
    streaming::{ChunkGenerator, Proto},
};
use horizon_core::{
    nbt::{Limits, Tag, write_named},
    position::ChunkPos,
    provenance::StackId,
};
use horizon_world::{
    DATA_VERSION,
    registry::{BlockRegistry, BlockStateId},
    worldgen::generator::SavedStructureStarts,
};
use std::{
    fs,
    sync::{atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

mod conversion;
mod probe;
mod world_conversion;
use probe::Probe;

const SHAPE: LevelShape = LevelShape::OVERWORLD;
const TARGET: Position = (-2, 3);
const ANCHOR: Position = (-3, 3);
const DELETED: Position = (-4, 3);

fn root() -> &'static Path {
    Path::new("world/chunks.horizon")
}

fn fixture_tables() -> &'static (BlockRegistry, Arc<Biomes>) {
    static TABLES: OnceLock<(BlockRegistry, Arc<Biomes>)> = OnceLock::new();
    TABLES.get_or_init(|| {
        let facts = br#"{"states":[
            ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
            ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}],
            ["minecraft:chest",false,false,"",{"id":"minecraft:chest"}],
            ["minecraft:comparator",false,false,"",{"id":"minecraft:comparator"}],
            ["minecraft:trial_spawner",false,false,"",{"id":"minecraft:trial_spawner"}]
        ],"defaults":{"minecraft:air":0,"minecraft:stone":1,"minecraft:chest":2,"minecraft:comparator":3,"minecraft:trial_spawner":4}}"#;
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
    })
}

fn context() -> BackendContext<'static> {
    let (registry, biomes) = fixture_tables();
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
    Arc::make_mut(chunk.saved.get_or_insert_default()).last_update = time;
}

fn open(vfs: Arc<dyn Vfs>) -> NativeBackend {
    NativeBackend::open(vfs, root(), SHAPE, Arc::default()).unwrap()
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
            noise_biomes: None,
            retrogen: None,
            terrain_pending: false,
            item_registry: None,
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
fn factory_refuses_unguarded_or_mixed_native_worlds() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    let factory = factory();
    let orphan = world.join("orphan");
    fs::create_dir_all(orphan.join(STORE_DIR)).unwrap();
    fs::write(orphan.join(STORE_DIR).join("commit.sec"), b"store").unwrap();
    assert!(factory(world, &orphan, SHAPE).is_err());
    save::Level::default().write_new_native(world).unwrap();
    for folder in ["region", "entities", "poi"] {
        let dimension = world.join(folder);
        let records = dimension.join(folder);
        fs::create_dir_all(&records).unwrap();
        fs::write(records.join("r.0.0.mca"), []).unwrap();
        assert!(factory(world, &dimension, SHAPE).is_err());
        assert!(!dimension.join(STORE_DIR).exists());
        fs::create_dir(dimension.join(STORE_DIR)).unwrap();
        assert!(factory(world, &dimension, SHAPE).is_err());
    }
    let dimension = world.join("invalid");
    fs::create_dir(&dimension).unwrap();
    fs::write(dimension.join(STORE_DIR), []).unwrap();
    assert!(factory(world, &dimension, SHAPE).is_err());
    fs::rename(world.join("level.dat"), world.join("missing-guard")).unwrap();
    let dimension = world.join("unguarded");
    assert!(factory(world, &dimension, SHAPE).is_err());
    assert!(!dimension.exists());
}

#[test]
#[cfg(unix)]
fn native_factory_rejects_symlinked_dimension_components() {
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir().unwrap();
    let world = directory.path().join("world");
    let other_world = directory.path().join("other");
    let local = world.join("local");
    save::Level::default().write_new_native(&world).unwrap();
    fs::create_dir(&other_world).unwrap();
    fs::create_dir(&local).unwrap();
    symlink(&other_world, world.join("linked_parent")).unwrap();
    symlink(&local, world.join("linked_leaf")).unwrap();
    let factory = factory();
    assert!(factory(&world, &world.join("linked_parent/new"), SHAPE).is_err());
    assert!(factory(&world, &world.join("linked_leaf"), SHAPE).is_err());
    assert!(!other_world.join("new").exists());
    assert!(!local.join(STORE_DIR).exists());
}

#[test]
fn canonical_paths_share_one_backend_and_reopen_after_drop() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    let root = world.join("dimension");
    save::Level::default().write_new_native(world).unwrap();
    let native = factory();
    let existing = factory();
    let first = native(world, &root, SHAPE).unwrap().unwrap();
    let second = existing(world, &root.join("../dimension"), SHAPE)
        .unwrap()
        .unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert!(existing(world, &root, LevelShape::NETHER).is_err());
    let weak = Arc::downgrade(&first);
    drop(first);
    drop(second);
    assert!(weak.upgrade().is_none());
    assert!(existing(world, &root, SHAPE).unwrap().is_some());
}

#[test]
fn factory_matches_case_aliases_only_when_the_filesystem_does() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    save::Level::default().write_new_native(world).unwrap();
    let native = factory();
    let first = native(world, &world.join("Dimension"), SHAPE)
        .unwrap()
        .unwrap();
    let alias = world.join("dimension");
    let same_directory = alias.exists();
    let second = native(world, &alias, SHAPE).unwrap().unwrap();
    assert_eq!(Arc::ptr_eq(&first, &second), same_directory);
}

#[test]
fn second_open_refuses_a_failed_backend() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    let root = world.join("dimension");
    save::Level::default().write_new_native(world).unwrap();
    let factory = factory();
    let first = factory(world, &root, SHAPE).unwrap().unwrap();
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
    let error = factory(world, &root, SHAPE)
        .err()
        .expect("second handle should not reuse a failed backend");
    assert!(error.to_string().contains("write entities"), "{error}");
    drop(first);
    fs::remove_dir(&obstruction).unwrap();
    let reopened = factory(world, &root, SHAPE).unwrap().unwrap();
    reopened
        .write("entities", &[((0, 0), BackendRecord::Tag(&tag))])
        .unwrap();
}

#[test]
fn native_world_savedir_round_trip_and_simultaneous_open() {
    install_once();
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path().join("native");
    let dimension = "minecraft:overworld";
    let root = save::dimension_dir(&world, dimension);
    let mut level = save::Level {
        name: "Before".into(),
        ..Default::default()
    };
    let guard;
    let expected = Arc::new(chunk(TARGET, 1));
    let mut second = chunk(ANCHOR, 2);
    change(&mut second, 23);
    let second = Arc::new(second);
    let context = context();
    let biomes = fixture_tables().1.clone();
    let load = |directory: &SaveDir, expected: &Chunk| {
        let actual = directory
            .load(expected.x, expected.z, context.registry, &biomes)
            .unwrap();
        assert_eq!(bytes(&export(&actual)), bytes(&export(expected)));
    };
    {
        let _lock = save::SessionLock::acquire(&world).unwrap();
        save::prepare_world_storage(&world, &mut level, true, true).unwrap();
        assert!(!save::dedicated_world_needs_creation(&world).unwrap());
        let first = SaveDir::for_world(&world, dimension, SHAPE).unwrap();
        guard = fs::read(world.join("level.dat")).unwrap();
        let other = SaveDir::for_world(&world, dimension, SHAPE).unwrap();
        first
            .save_later(&[Arc::clone(&expected)], context.registry, &biomes)
            .unwrap();
        first.flush().unwrap();
        assert_eq!(other.saved_chunk_modified(second.x, second.z), None);
        let modified = fs::metadata(root.join(STORE_DIR).join("r.-1.0.sr"))
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let stamp = other.saved_chunk_modified(expected.x, expected.z).unwrap();
        assert!(stamp >= modified.as_secs() as i64);
        load(&other, &expected);
        other
            .save_later(&[Arc::clone(&second)], context.registry, &biomes)
            .unwrap();
        other.flush().unwrap();
        load(&first, &second);
        level.name = "After".into();
        level.write_without_player(&world).unwrap();
    }
    assert!(root.join(STORE_DIR).is_dir());
    assert!(!root.join("region").exists());
    let _lock = save::SessionLock::acquire(&world).unwrap();
    let mut level = save::Level::read(&world).unwrap();
    assert_eq!(level.name, "After");
    save::prepare_world_storage(&world, &mut level, false, false).unwrap();
    let reopened = SaveDir::for_world(&world, dimension, SHAPE).unwrap();
    load(&reopened, &expected);
    load(&reopened, &second);
    assert!(reopened.saved_chunk_modified(second.x, second.z).is_some());
    assert_eq!(fs::read(world.join("level.dat")).unwrap(), guard);
    assert!(!world.join("level.dat_old").exists());
    drop(reopened);
    fs::rename(root.join(STORE_DIR), directory.path().join("missing-store")).unwrap();
    assert!(save::dedicated_world_needs_creation(&world).is_err());
}

fn install_once() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| assert!(install()));
}

#[test]
fn native_pack_selection_is_readable_before_the_first_dimension_opens() {
    install_once();
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let packs = (
        vec!["vanilla".into(), "file/on".into()],
        vec!["file/off".into()],
    );
    let mut level = save::Level {
        data_packs: Some(packs.clone()),
        ..Default::default()
    };
    save::prepare_world_storage(world, &mut level, true, true).unwrap();
    save::validate_native_guard(world).unwrap();
    assert_eq!(save::data_pack_selection(world), Some(packs));
}

#[test]
fn native_world_new_dimension_follows_marker_with_switch_off() {
    install_once();
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    let mut level = save::Level::default();
    save::prepare_world_storage(world, &mut level, true, true).unwrap();
    save::prepare_world_storage(world, &mut level, false, false).unwrap();
    let custom = SaveDir::for_world(world, "pack:nested/level", SHAPE).unwrap();
    assert_eq!(custom.root, world.join("dimensions/pack/nested/level"));
    assert!(custom.root.join(STORE_DIR).is_dir());
}

#[test]
fn anvil_world_new_dimension_ignores_the_switch() {
    install_once();
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    let mut level = save::Level::default();
    save::prepare_world_storage(world, &mut level, true, false).unwrap();
    assert!(!world.join("level.dat").exists());
    level.write(world).unwrap();
    save::prepare_world_storage(world, &mut level, false, true).unwrap();
    let nether = SaveDir::for_world(world, "minecraft:the_nether", LevelShape::NETHER).unwrap();
    assert!(!nether.root.join(STORE_DIR).exists());
    assert!(!world.join(save::NATIVE_LEVEL).exists());
}

#[test]
fn native_world_creation_refuses_an_existing_chunk_without_metadata() {
    install_once();
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    let dimension = save::dimension_dir(world, "minecraft:the_nether");
    fs::create_dir_all(dimension.join("entities")).unwrap();
    fs::write(dimension.join("entities/r.0.0.mca"), []).unwrap();
    let result = save::prepare_world_storage(world, &mut save::Level::default(), true, true);
    assert!(result.is_err());
    assert!(!world.join("level.dat").exists());
}

#[test]
fn a_rejected_native_chunk_keeps_its_delta_and_only_it_needs_another_save() {
    let dir = tempfile::tempdir().unwrap();
    save::Level::default().write_new_native(dir.path()).unwrap();
    let native = factory();
    let open = || {
        let backend = native(dir.path(), dir.path(), SHAPE).unwrap().unwrap();
        SaveDir::with_backend(dir.path().to_owned(), SHAPE, backend)
    };
    let context = context();
    let biomes = Arc::new(context.biomes.clone());
    let backend = Arc::new(
        NativeBackend::open(
            Arc::new(RealVfs::new(SyncMode::Full)),
            &dir.path().join(STORE_DIR),
            SHAPE,
            Arc::default(),
        )
        .unwrap(),
    );
    let save = SaveDir::with_backend(dir.path().to_owned(), SHAPE, backend.clone());
    let mut target = chunk(TARGET, 1);
    let write = |chunks: &[Arc<Chunk>]| {
        save.save_later(chunks, context.registry, &biomes).unwrap();
        save.flush().unwrap();
    };
    write(&[Arc::new(target.clone())]);
    change(&mut target, 99);
    write(&[Arc::new(target.clone())]);
    assert!(backend.store.contains_key(part(TARGET)).unwrap());
    let previous = bytes(&export(&target));
    change(&mut target, 100);
    Arc::make_mut(target.saved.as_mut().unwrap())
        .root
        .insert("example:bad".into(), Tag::End);
    let batch = [
        Arc::new(chunk(ANCHOR, 10)),
        Arc::new(target),
        Arc::new(chunk((-1, 3), 12)),
        Arc::new(chunk((0, 3), 13)),
    ];
    write(&batch);
    assert_eq!(save.failed_chunk_writes(), [TARGET].into_iter().collect());
    assert_eq!(save.pending_writes(), 1);
    assert_eq!(
        save.read_record("region", TARGET.0, TARGET.1)
            .unwrap()
            .tag
            .get("LastUpdate"),
        Some(&Tag::Long(100))
    );
    assert!(backend.store.contains_key(part(TARGET)).unwrap());
    drop(save);
    drop(backend);

    let reopened = open();
    for snapshot in &batch {
        let at = (snapshot.x, snapshot.z);
        let actual = reopened
            .load(at.0, at.1, context.registry, &biomes)
            .unwrap();
        if at == TARGET {
            assert_eq!(bytes(&export(&actual)), previous);
        } else {
            assert_eq!(bytes(&export(&actual)), bytes(&export(snapshot)));
        }
    }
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
    assert!(!backend.store.contains_key(part(TARGET)).unwrap());
    assert_eq!(read(&backend, TARGET), Export::Missing);
    assert_eq!(read_tag_at(&backend, TARGET), None);

    pair_with_delta(&backend, TARGET, 5);
    let tag = proto(chunk(TARGET, 6));
    backend
        .write("region", &[(TARGET, BackendRecord::Tag(&tag))])
        .unwrap();
    assert!(!backend.store.contains_key(part(TARGET)).unwrap());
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
    let mut saved = backend.saved_chunk_positions().unwrap();
    saved.sort_unstable();
    assert_eq!(saved, [TARGET, (0, 0)]);
}

#[test]
fn invalid_read_folder_does_not_disable_saving() {
    let backend = open(Arc::new(SimVfs::new()));
    assert!(backend.read_tag("entity", TARGET.0, TARGET.1).is_err());
    let chunk = chunk(TARGET, 7);
    write_chunk(&backend, &chunk).unwrap();
    assert_eq!(
        read(&backend, TARGET),
        Export::Native(bytes(&export(&chunk)))
    );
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
fn rejects_region_tag_with_wrong_coordinates_before_publication() {
    let backend = open(Arc::new(SimVfs::new()));
    let wrong = proto(chunk((TARGET.0 + 1, TARGET.1), 2));
    assert!(
        backend
            .write("region", &[(TARGET, BackendRecord::Tag(&wrong))])
            .is_err()
    );
    assert!(
        backend
            .read_tag("region", TARGET.0, TARGET.1)
            .unwrap()
            .is_none()
    );
    assert!(backend.storage_failure().is_none());
}

#[test]
fn mismatched_read_context_does_not_latch_world_health() {
    let backend = open(Arc::new(SimVfs::new()));
    let mut wrong = context();
    wrong.shape = LevelShape::NETHER;
    assert!(backend.load_chunk(TARGET.0, TARGET.1, &wrong).is_err());
    assert!(backend.storage_failure().is_none());
    let expected = chunk(TARGET, 5);
    write_chunk(&backend, &expected).unwrap();
    assert_eq!(
        read(&backend, TARGET),
        Export::Native(bytes(&export(&expected)))
    );
}

#[test]
fn anvil_dimension_with_child_dimension_named_like_native_store_opens() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    save::Level::default().write(world).unwrap();
    let parent = save::dimension_dir(world, "test:a");
    let child = save::dimension_dir(world, "test:a/chunks.horizon");
    fs::create_dir_all(parent.join("region")).unwrap();
    fs::create_dir_all(child.join("region")).unwrap();
    let factory = factory();
    assert!(factory(world, &parent, SHAPE).unwrap().is_none());
    fs::write(child.join("commit.sec"), b"store").unwrap();
    assert!(factory(world, &parent, SHAPE).is_err());
}

#[test]
fn anvil_dimension_with_empty_child_dimension_named_like_native_store_opens() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    save::Level::default().write(world).unwrap();
    let parent = save::dimension_dir(world, "test:a");
    let child = save::dimension_dir(world, "test:a/chunks.horizon");
    fs::create_dir_all(parent.join("region")).unwrap();
    fs::create_dir_all(&child).unwrap();
    let factory = factory();
    assert!(factory(world, &parent, SHAPE).unwrap().is_none());
    fs::write(child.join("r.0.0.sr"), b"store").unwrap();
    assert!(factory(world, &parent, SHAPE).is_err());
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
        assert!(backend.saved_chunk_positions().is_err());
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

#[derive(Default)]
struct StartsProbe(OnceLock<Arc<SavedStructureStarts>>);

impl ChunkGenerator for StartsProbe {
    type Worker = ();

    fn worker(&self) {}

    fn set_saved_starts(&self, source: Arc<SavedStructureStarts>) {
        self.0.set(source).ok().unwrap();
    }

    fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
        Box::new((x, z))
    }

    fn finish(&self, proto: Proto) -> Chunk {
        let (x, z) = *proto.downcast::<Position>().unwrap();
        Chunk::with_layout(x, z, SHAPE.column())
    }
}

fn persistent(save: Arc<SaveDir>) -> Persistent<StartsProbe> {
    let context = context();
    Persistent {
        inner: Arc::default(),
        save,
        registry: Arc::new(Assets {
            registry: context.registry.clone(),
            properties: Properties::for_tests(&[
                (true, false, false, false),
                (false, false, true, true),
                (false, false, true, true),
            ]),
            material_states: [BlockStateId(0); 6],
            blocks_fluid_flow: Default::default(),
        }),
        biomes: fixture_tables().1.clone(),
    }
}

fn assert_read_failure_preserves_autosave_records(
    trigger: impl FnOnce(&SaveDir, &StartsProbe),
    operation: &str,
) {
    let vfs = Arc::new(SimVfs::new());
    let backend = Arc::new(open(vfs.clone()));
    let save = Arc::new(SaveDir::with_backend(
        "world".into(),
        SHAPE,
        backend.clone(),
    ));
    let context = context();
    let generator = persistent(save.clone());
    let inner = generator.inner.clone();
    let biomes = generator.biomes.clone();
    generator.worker();
    let mut target = pair_with_delta(&backend, TARGET, 1);
    Arc::make_mut(target.saved.as_mut().unwrap()).root.insert(
        "structures".into(),
        Tag::compound([(
            "starts",
            Tag::compound([(
                "minecraft:village",
                Tag::compound([("references", Tag::Int(1))]),
            )]),
        )]),
    );
    write_chunk(backend.as_ref(), &target).unwrap();
    let anchor = chunk(ANCHOR, 3);
    write_chunk(backend.as_ref(), &anchor).unwrap();
    let mob = Tag::compound([("id", Tag::String("minecraft:pig".into()))]);
    save.save_entities(vec![(TARGET, vec![mob.clone()])])
        .unwrap();
    let poi = NamedTag {
        name: "".into(),
        tag: Tag::compound([("DataVersion", Tag::Int(DATA_VERSION))]),
    };
    backend
        .write("poi", &[(TARGET, BackendRecord::Tag(&poi))])
        .unwrap();
    let starts = inner.0.get().unwrap();
    assert!(
        starts(ChunkPos::new(TARGET.0, TARGET.1))
            .unwrap()
            .contains_key(&"minecraft:village".into())
    );
    assert_eq!(save.load_entities(TARGET.0, TARGET.1), [mob]);
    assert!(save.load(30, 30, context.registry, &biomes).is_none());
    assert!(
        save.storage_failure().is_none(),
        "a missing record must not latch"
    );
    let keys = [
        Key::chunk(TARGET.0, TARGET.1),
        part(TARGET),
        Key::chunk(ANCHOR.0, ANCHOR.1),
        Key::new(KIND_ENTITIES, TARGET.0, TARGET.1),
        Key::new(KIND_POI, TARGET.0, TARGET.1),
    ];
    let records = |backend: &NativeBackend| keys.map(|key| backend.store.read(key).unwrap());
    let originals = records(&backend);
    assert!(originals.iter().all(Option::is_some));

    let replacements = [Arc::new(chunk(TARGET, 8)), Arc::new(chunk(ANCHOR, 9))];
    let queue_autosave = || {
        (
            save.save_later(&replacements, context.registry, &biomes),
            save.save_entities_later(vec![(TARGET, Vec::new())]),
        )
    };
    let writer = backend.writer.lock().unwrap();
    save.save_later(&replacements[1..], context.registry, &biomes)
        .unwrap();
    vfs.set_faults(FaultPlan {
        ops: Op::Read.bit(),
        nth: 1,
        repeat: 1,
        ..FaultPlan::NONE
    });
    trigger(&save, &inner);
    assert_eq!(vfs.faults_injected(), 1);
    vfs.set_faults(FaultPlan::NONE);
    drop(writer);
    let flushed = save.flush();
    assert!(
        records(&backend) == originals,
        "{operation} let autosave replace a record"
    );
    assert!(flushed.is_err());
    let failure = save.storage_failure().unwrap();
    assert!(failure.contains(operation), "{failure}");
    for folder in ["region", "entities", "poi"] {
        assert!(
            backend
                .write(folder, &[(TARGET, BackendRecord::Delete)])
                .is_err()
        );
    }
    assert_eq!(save.storage_failure(), Some(failure));

    let (chunks, entities) = queue_autosave();
    assert!(chunks.unwrap_err().is::<save::StorageFailed>());
    assert!(entities.unwrap_err().is::<save::StorageFailed>());
    drop(generator);
    drop(inner);
    drop(save);
    drop(backend);
    let reopened = open(vfs);
    assert_eq!(records(&reopened), originals);
    assert!(reopened.storage_failure().is_none());
    write_chunk(&reopened, &replacements[0]).unwrap();
}

#[test]
fn native_table_mismatch_stops_writes() {
    let backend = open(Arc::new(SimVfs::new()));
    write_chunk(&backend, &chunk(TARGET, 1)).unwrap();
    let (registry, _) = BlockRegistry::from_facts_json_bytes(
        br#"{
        "states":[["minecraft:air",true,false,"",{"id":"minecraft:air"}]],
        "defaults":{"minecraft:air":0}
    }"#,
    )
    .unwrap();
    let context = BackendContext {
        registry: &registry,
        ..context()
    };
    assert!(backend.load_chunk(TARGET.0, TARGET.1, &context).is_err());
    assert!(
        backend
            .storage_failure()
            .unwrap()
            .contains("block state table mismatch")
    );
    assert!(
        backend
            .write("region", &[(TARGET, BackendRecord::Delete)])
            .is_err()
    );
}

#[test]
fn failed_entity_read_cannot_delete_the_record_during_autosave_or_close() {
    assert_read_failure_preserves_autosave_records(
        |save, _| {
            assert!(save.load_entities(TARGET.0, TARGET.1).is_empty());
        },
        "read entities",
    );
}

#[test]
fn a_bad_entity_list_stops_native_saves_even_after_a_good_read() {
    let backend = Arc::new(open(Arc::new(SimVfs::new())));
    let save = SaveDir::with_backend("world".into(), SHAPE, backend.clone());
    assert!(save.load_entities(TARGET.0, TARGET.1).is_empty());
    assert!(save.storage_failure().is_none());
    let tag = NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("Entities", Tag::Int(1)),
        ]),
    };
    backend
        .write("entities", &[(TARGET, BackendRecord::Tag(&tag))])
        .unwrap();
    let key = Key::new(KIND_ENTITIES, TARGET.0, TARGET.1);
    let original = backend.store.read(key).unwrap().unwrap();
    assert!(save.load_entities(TARGET.0, TARGET.1).is_empty());
    assert!(
        save.storage_failure()
            .unwrap()
            .contains("invalid saved entity list")
    );
    assert!(save.load_entities(ANCHOR.0, ANCHOR.1).is_empty());
    assert!(save.save_entities(vec![(TARGET, Vec::new())]).is_err());
    assert!(write_chunk(backend.as_ref(), &chunk(ANCHOR, 7)).is_err());
    assert_eq!(backend.store.read(key).unwrap(), Some(original));
}

#[test]
fn failed_structure_start_read_cannot_save_fallback_terrain_during_autosave_or_close() {
    assert_read_failure_preserves_autosave_records(
        |_, probe| {
            assert!(probe.0.get().unwrap()(ChunkPos::new(TARGET.0, TARGET.1)).is_none());
        },
        "read region",
    );
}

#[test]
fn failed_chunk_read_cannot_save_regenerated_terrain_during_autosave_or_close() {
    assert_read_failure_preserves_autosave_records(
        |save, _| {
            let ctx = context();
            assert!(
                save.load(TARGET.0, TARGET.1, ctx.registry, ctx.biomes)
                    .is_none()
            );
        },
        "load chunk",
    );
}

#[test]
fn a_rootless_published_region_latches_on_chunk_load_and_listing() {
    let vfs = Arc::new(SimVfs::new());
    let backend = open(vfs.clone());
    pair_with_delta(&backend, TARGET, 1);
    drop(backend);
    let (rx, rz) = Key::chunk(TARGET.0, TARGET.1).region();
    let file = vfs
        .open(&root().join(format!("r.{rx}.{rz}.sr")), false)
        .unwrap();
    file.write_at(&vec![0; HEADER_BYTES as usize], 0).unwrap();
    file.sync().unwrap();
    let mut damaged = vec![0; file.len().unwrap() as usize];
    read_exact_at(&*file, &mut damaged, 0).unwrap();

    for list in [false, true] {
        let backend = open(vfs.clone());
        if list {
            assert!(backend.region_chunks(rx, rz).is_err());
        } else {
            assert!(backend.load_chunk(TARGET.0, TARGET.1, &context()).is_err());
        }
        assert!(backend.storage_failure().unwrap().contains("no valid root"));
        assert!(write_chunk(&backend, &chunk(TARGET, 7)).is_err());
    }
    let mut after = vec![0; file.len().unwrap() as usize];
    read_exact_at(&*file, &mut after, 0).unwrap();
    assert_eq!(after, damaged);
}

#[test]
fn an_unknown_terrain_status_latches_on_full_and_proto_reads() {
    for load_proto in [false, true] {
        let backend = Arc::new(open(Arc::new(SimVfs::new())));
        let save = SaveDir::with_backend("world".into(), SHAPE, backend.clone());
        let mut tag = proto(chunk(TARGET, 1));
        let ctx = context();
        let write = |tag: &NamedTag| backend.write("region", &[(TARGET, BackendRecord::Tag(tag))]);
        write(&tag).unwrap();
        assert!(
            save.load(TARGET.0, TARGET.1, ctx.registry, ctx.biomes)
                .is_none()
        );
        assert!(
            save.load_proto(TARGET.0, TARGET.1, ctx.registry, ctx.biomes)
                .is_some()
        );
        assert!(save.storage_failure().is_none());

        let Tag::Compound(root) = &mut tag.tag else {
            unreachable!()
        };
        root.insert("status".into(), Tag::String("minecraft:unknown".into()));
        write(&tag).unwrap();
        if load_proto {
            assert!(
                save.load_proto(TARGET.0, TARGET.1, ctx.registry, ctx.biomes)
                    .is_none()
            );
        } else {
            assert!(
                save.load(TARGET.0, TARGET.1, ctx.registry, ctx.biomes)
                    .is_none()
            );
        }
        assert!(
            save.storage_failure()
                .unwrap()
                .contains("unknown chunk status")
        );
        assert!(write_chunk(backend.as_ref(), &chunk(TARGET, 7)).is_err());
    }
}

#[test]
fn undecodable_native_full_and_proto_records_latch() {
    let ctx = context();

    // Status ":full" passes ChunkStatus::from_nbt but decode_with rejects it.
    {
        let backend = Arc::new(open(Arc::new(SimVfs::new())));
        let save = SaveDir::with_backend("world".into(), SHAPE, backend.clone());
        let mut tag = export(&chunk(TARGET, 1));
        let Tag::Compound(root) = &mut tag.tag else {
            unreachable!()
        };
        root.insert("status".into(), Tag::String(":full".into()));
        backend
            .write("region", &[(TARGET, BackendRecord::Tag(&tag))])
            .unwrap();
        assert!(
            save.load(TARGET.0, TARGET.1, ctx.registry, ctx.biomes)
                .is_none()
        );
        assert!(
            save.storage_failure()
                .unwrap()
                .contains("invalid native full chunk record")
        );
        assert!(write_chunk(backend.as_ref(), &chunk(TARGET, 7)).is_err());
    }

    // Missing top-level xPos/zPos (only under Level at current DataVersion) latches on both
    // full and proto loads, while normal early-status records do not latch.
    for load_proto in [false, true] {
        let backend = Arc::new(open(Arc::new(SimVfs::new())));
        let save = SaveDir::with_backend("world".into(), SHAPE, backend.clone());

        let mut early = proto(chunk(ANCHOR, 1));
        let Tag::Compound(early_root) = &mut early.tag else {
            unreachable!()
        };
        early_root.insert("status".into(), Tag::String("minecraft:biomes".into()));
        backend
            .write("region", &[(ANCHOR, BackendRecord::Tag(&early))])
            .unwrap();
        assert!(
            save.load(ANCHOR.0, ANCHOR.1, ctx.registry, ctx.biomes)
                .is_none()
        );
        assert!(
            save.load_proto(ANCHOR.0, ANCHOR.1, ctx.registry, ctx.biomes)
                .is_none()
        );
        assert!(save.storage_failure().is_none());

        let mut tag = if load_proto {
            proto(chunk(TARGET, 2))
        } else {
            export(&chunk(TARGET, 2))
        };
        let Tag::Compound(root) = &mut tag.tag else {
            unreachable!()
        };
        let x = root.remove(&"xPos".into()).unwrap();
        let z = root.remove(&"zPos".into()).unwrap();
        root.insert("Level".into(), Tag::compound([("xPos", x), ("zPos", z)]));
        backend
            .write("region", &[(TARGET, BackendRecord::Tag(&tag))])
            .unwrap();
        if load_proto {
            assert!(
                save.load_proto(TARGET.0, TARGET.1, ctx.registry, ctx.biomes)
                    .is_none()
            );
            assert!(
                save.storage_failure()
                    .unwrap()
                    .contains("invalid native proto chunk record")
            );
        } else {
            assert!(
                save.load(TARGET.0, TARGET.1, ctx.registry, ctx.biomes)
                    .is_none()
            );
            assert!(
                save.storage_failure()
                    .unwrap()
                    .contains("invalid native full chunk record")
            );
        }
        assert!(write_chunk(backend.as_ref(), &chunk(TARGET, 7)).is_err());
    }
}

#[test]
fn missing_structure_starts_latch_before_generation_can_save() {
    for missing_structures in [true, false] {
        let backend = Arc::new(open(Arc::new(SimVfs::new())));
        let save = Arc::new(SaveDir::with_backend(
            "world".into(),
            SHAPE,
            backend.clone(),
        ));
        let generator = persistent(save.clone());
        generator.worker();
        let mut tag = export(&chunk(TARGET, 1));
        let Tag::Compound(root) = &mut tag.tag else {
            unreachable!()
        };
        if missing_structures {
            root.remove(&"structures".into());
        } else {
            root.insert("structures".into(), Tag::Compound(Default::default()));
        }
        backend
            .write("region", &[(TARGET, BackendRecord::Tag(&tag))])
            .unwrap();
        let starts = generator.inner.0.get().unwrap();
        assert!(starts(ChunkPos::new(TARGET.0, TARGET.1)).is_none());
        assert!(
            save.storage_failure()
                .unwrap()
                .contains("invalid saved structure starts")
        );
        assert!(write_chunk(backend.as_ref(), &chunk(ANCHOR, 7)).is_err());
    }
}

#[test]
fn malformed_poi_sections_cannot_be_replaced_by_a_save() {
    for sections in [
        None,
        Some(Tag::Int(1)),
        Some(Tag::compound([("0", Tag::Int(1))])),
    ] {
        let backend = Arc::new(open(Arc::new(SimVfs::new())));
        let save = Arc::new(SaveDir::with_backend(
            "world".into(),
            SHAPE,
            backend.clone(),
        ));
        let generator = persistent(save.clone());
        assert!(generator.load(ANCHOR.0, ANCHOR.1).is_none());
        assert!(save.storage_failure().is_none());
        let mut fields = vec![("DataVersion", Tag::Int(DATA_VERSION))];
        if let Some(sections) = sections {
            fields.push(("Sections", sections));
        }
        let tag = NamedTag {
            name: "".into(),
            tag: Tag::compound(fields),
        };
        backend
            .write("poi", &[(TARGET, BackendRecord::Tag(&tag))])
            .unwrap();
        let key = Key::new(KIND_POI, TARGET.0, TARGET.1);
        let original = backend.store.read(key).unwrap().unwrap();

        let ctx = context();
        assert!(
            save.save(&[Arc::new(chunk(TARGET, 7))], ctx.registry, ctx.biomes)
                .is_err()
        );
        assert!(
            save.storage_failure()
                .unwrap()
                .contains("invalid saved POI sections")
        );
        assert_eq!(
            backend.store.read(key).unwrap().as_deref(),
            Some(original.as_slice())
        );
    }
}

#[test]
fn corrupt_record_checksum_latches_all_dimensions_until_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    save::Level::default().write_new_native(world).unwrap();
    let native = factory();
    let open_dim = |dim, shape| {
        native(world, &save::dimension_dir(world, dim), shape)
            .unwrap()
            .unwrap()
    };
    let overworld = save::dimension_dir(world, "minecraft:overworld");
    let key = Key::new(KIND_ENTITIES, TARGET.0, TARGET.1);
    let tag = NamedTag {
        name: "".into(),
        tag: Tag::Int(5),
    };
    let mut bytes = encode_tag(&tag, Codec::None).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    {
        let store = SectorStore::open(
            Arc::new(RealVfs::new(SyncMode::Full)),
            &overworld.join(STORE_DIR),
            SectorOptions::default(),
        )
        .unwrap();
        store.write(&[(key, Some(&bytes))]).unwrap();
        store.sync().unwrap();
    }
    let overworld = open_dim("minecraft:overworld", SHAPE);
    let nether = open_dim("minecraft:the_nether", LevelShape::NETHER);
    assert!(overworld.read_tag("entities", TARGET.0, TARGET.1).is_err());
    assert!(overworld.storage_failure().unwrap().contains("checksum"));
    assert_eq!(nether.storage_failure(), overworld.storage_failure());
    assert!(
        nether
            .write("entities", &[(TARGET, BackendRecord::Tag(&tag))])
            .is_err()
    );
    let end = open_dim("minecraft:the_end", SHAPE);
    assert_eq!(end.storage_failure(), overworld.storage_failure());
    assert!(
        !save::dimension_dir(world, "minecraft:the_end")
            .join(STORE_DIR)
            .exists()
    );
    drop(overworld);
    drop(nether);
    assert!(
        open_dim("minecraft:overworld", SHAPE)
            .storage_failure()
            .is_some()
    );
    drop(end);
    let reopened = open_dim("minecraft:the_nether", LevelShape::NETHER);
    assert!(reopened.storage_failure().is_none());
    reopened
        .write("entities", &[(TARGET, BackendRecord::Tag(&tag))])
        .unwrap();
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
    // No writes need to reach a stopped backend for a barrier to fail.
    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::with_backend(dir.path().to_owned(), SHAPE, Arc::new(backend));
    let error = save.flush().unwrap_err().to_string();
    assert!(error.contains("post-commit maintenance"), "{error}");
    assert!(save.writes_finished().is_err());
    drop(save);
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
fn damaged_last_flush_after_power_loss_stops_saves_instead_of_rolling_back() {
    let vfs = Arc::new(SimVfs::new());
    let backend = open(vfs.clone());
    pair_with_delta(&backend, TARGET, 1);
    let delta = backend.store.read(part(TARGET)).unwrap().unwrap();
    vfs.lose_power_after(0);
    drop(backend);
    let image = Arc::new(vfs.crash(Crash::LoseAll, &mut Rng::new(0)));
    corrupt_payload(&image, &delta);

    let reopened = open(image);
    assert!(reopened.load_chunk(TARGET.0, TARGET.1, &context()).is_err());
    assert!(reopened.storage_failure().unwrap().contains("checksum"));
    assert!(write_chunk(&reopened, &chunk(ANCHOR, 3)).is_err());
}

fn corrupt_payload(vfs: &SimVfs, payload: &[u8]) {
    let (rx, rz) = part(TARGET).region();
    let path = root().join(format!("r.{rx}.{rz}.sr"));
    let file = vfs.open(&path, false).unwrap();
    let mut bytes = vec![0; file.len().unwrap() as usize];
    read_exact_at(&*file, &mut bytes, 0).unwrap();
    let offset = bytes
        .windows(payload.len())
        .position(|w| w == payload)
        .unwrap();
    assert!(vfs.corrupt_bit(&path, offset as u64 * 8));
}

#[test]
fn torn_replacement_restores_the_previous_base_and_delta_together() {
    let vfs = Arc::new(SimVfs::new());
    let backend = open(vfs.clone());
    let prior = pair_with_delta(&backend, TARGET, 1);
    let base = Key::chunk(TARGET.0, TARGET.1);
    let replacement = b"uncommitted replacement payload";
    backend
        .store
        .write(&[(base, Some(replacement)), (part(TARGET), None)])
        .unwrap();
    vfs.lose_power_after(0);
    drop(backend);
    let image = Arc::new(vfs.crash(Crash::KeepAll, &mut Rng::new(0)));
    corrupt_payload(&image, replacement);
    let reopened = open(image);
    assert_eq!(
        read(&reopened, TARGET),
        Export::Native(bytes(&export(&prior)))
    );
}

#[test]
fn interrupted_full_replacement_never_reads_an_obsolete_damaged_delta() {
    let probe = Arc::new(Probe::default());
    let backend = open(probe.clone());
    pair_with_delta(&backend, TARGET, 1);
    let delta = backend.store.read(part(TARGET)).unwrap().unwrap();
    corrupt_payload(&probe.sim, &delta);
    let replacement = chunk(TARGET, 3);
    let power = probe.sim.clone();
    probe.on_next_sync(move || power.lose_power_after(0));
    let _ = write_chunk(&backend, &replacement);
    drop(backend);

    let reopened = open(Arc::new(probe.sim.crash(Crash::LoseAll, &mut Rng::new(0))));
    assert_eq!(
        read(&reopened, TARGET),
        Export::Native(bytes(&export(&replacement)))
    );
    assert!(!reopened.store.contains_key(part(TARGET)).unwrap());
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
        assert!(!recovered.store.contains_key(part(TARGET)).unwrap());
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
    let mut large_record = |(x, z)| NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("xPos", Tag::Int(x)),
            ("zPos", Tag::Int(z)),
            (
                "payload",
                Tag::ByteArray((0..16_384).map(|_| payload.next_u64() as u8).collect()),
            ),
        ]),
    };
    let hole = large_record(HOLE);
    let large = large_record(RELOCATED);
    let large_export = Export::Tag(bytes(&large));
    let inserted = large_record(INSERTED);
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
                    (HOLE, BackendRecord::Tag(&hole)),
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
            !backend.store.contains_key(part(CLEANUP)).unwrap(),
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

#[test]
fn structure_frontiers_are_frozen_per_dimension_and_reject_incomplete_scans() {
    use horizon_client_lib::save::dimension_dir;
    install_once();
    let tmp = tempfile::tempdir().unwrap();
    let open = |id| SaveDir::new(dimension_dir(tmp.path(), id), LevelShape::OVERWORLD);
    let first = open("a_b:c");
    let second = open("a:b_c");
    let origin = horizon_core::position::ChunkPos::new(0, 0);
    assert!(
        first
            .structure_seed_selector(tmp.path(), "a_b:c", 1)
            .unwrap()
            .applies(origin)
    );
    for save in [&first, &second] {
        let region = save.root.join("region");
        std::fs::create_dir_all(&region).unwrap();
        std::fs::write(region.join("r.0.0.mca"), [0; 128]).unwrap();
    }
    // A restart uses the original empty snapshot even after the store changes.
    assert!(
        open("a_b:c")
            .structure_seed_selector(tmp.path(), "a_b:c", 1)
            .unwrap()
            .applies(origin)
    );
    assert!(
        second
            .structure_seed_selector(tmp.path(), "a:b_c", 1)
            .is_err()
    );
    let mut header = [0; 4096];
    header[..4].copy_from_slice(&[0, 0, 2, 1]);
    std::fs::write(second.root.join("region/r.0.0.mca"), header).unwrap();
    let frontier = second
        .structure_seed_selector(tmp.path(), "a:b_c", 1)
        .unwrap();
    assert!(!frontier.applies(horizon_core::position::ChunkPos::new(10, -10)));
    assert!(frontier.applies(horizon_core::position::ChunkPos::new(11, -10)));
}

fn test_registry(facts: &[u8]) -> BlockRegistry {
    BlockRegistry::from_facts_json_bytes(facts).unwrap().0
}

fn test_biomes(names: &[&str]) -> Biomes {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data/minecraft/worldgen/biome");
    fs::create_dir_all(&path).unwrap();
    for name in names {
        fs::write(path.join(format!("{name}.json")), "{}").unwrap();
    }
    Biomes::load_for_server(&ResourceRoot::directory(dir.path().to_path_buf())).unwrap()
}

#[test]
fn persists_registry_maps_and_remaps_across_reopens_and_mixed_registries() {
    let vfs = Arc::new(SimVfs::default());

    // Session 1 (R1): write chunk A (with a delta) and chunk B.
    let backend1 = open(vfs.clone());
    let mut chunk_a = chunk(TARGET, 101);
    Arc::make_mut(&mut chunk_a.sections[0]).blocks.set(0, 2); // chest
    Arc::make_mut(&mut chunk_a.sections[0]).blocks.set(1, 3); // comparator
    backend1
        .write(
            "region",
            &[(TARGET, BackendRecord::Chunk(&chunk_a, context(), None))],
        )
        .unwrap();
    Arc::make_mut(&mut chunk_a.sections[1]).blocks.set(7, 4); // trial_spawner -> delta
    backend1
        .write(
            "region",
            &[(TARGET, BackendRecord::Chunk(&chunk_a, context(), None))],
        )
        .unwrap();
    assert!(backend1.store.contains_key(part(TARGET)).unwrap());

    let mut chunk_b = chunk(ANCHOR, 202);
    Arc::make_mut(&mut chunk_b.sections[0]).blocks.set(0, 1); // stone
    Arc::make_mut(&mut chunk_b.sections[0]).blocks.set(1, 4); // trial_spawner
    backend1
        .write(
            "region",
            &[(ANCHOR, BackendRecord::Chunk(&chunk_b, context(), None))],
        )
        .unwrap();
    drop(backend1);

    // Session 2 (R2): reordered and extended blocks + biomes.
    let reg2 = test_registry(
        br#"{"states":[
            ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
            ["minecraft:oak_planks",false,false,"",{"id":"minecraft:oak_planks"}],
            ["minecraft:trial_spawner",false,false,"",{"id":"minecraft:trial_spawner"}],
            ["minecraft:comparator",false,false,"",{"id":"minecraft:comparator"}],
            ["minecraft:chest",false,false,"",{"id":"minecraft:chest"}],
            ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}]
        ],"defaults":{"minecraft:air":0,"minecraft:oak_planks":1,"minecraft:trial_spawner":2,"minecraft:comparator":3,"minecraft:chest":4,"minecraft:stone":5}}"#,
    );
    let biomes2 = test_biomes(&["desert", "plains"]);
    let ctx2 = BackendContext {
        registry: &reg2,
        biomes: &biomes2,
        tables: None,
        shape: SHAPE,
    };

    let backend2 = open(vfs.clone());
    let BackendChunk::Chunk(loaded_a) = backend2
        .load_chunk(TARGET.0, TARGET.1, &ctx2)
        .unwrap()
        .unwrap()
    else {
        panic!("expected native chunk");
    };
    assert_eq!(loaded_a.sections[0].blocks.get(0), 4); // chest
    assert_eq!(loaded_a.sections[0].blocks.get(1), 3); // comparator
    assert_eq!(loaded_a.sections[1].blocks.get(7), 2); // trial_spawner (from R1 delta)
    assert_eq!(
        loaded_a.sections[0].biomes.get(0),
        u32::from(biomes2.id("minecraft:plains"))
    );

    // Re-save chunk B under R2 (store now holds mixed R1 + R2 records).
    let BackendChunk::Chunk(mut loaded_b) = backend2
        .load_chunk(ANCHOR.0, ANCHOR.1, &ctx2)
        .unwrap()
        .unwrap()
    else {
        panic!("expected native chunk");
    };
    assert_eq!(loaded_b.sections[0].blocks.get(0), 5); // stone
    assert_eq!(loaded_b.sections[0].blocks.get(1), 2); // trial_spawner
    Arc::make_mut(&mut loaded_b.sections[0]).blocks.set(2, 1); // oak_planks (R2-only)
    backend2
        .write(
            "region",
            &[(ANCHOR, BackendRecord::Chunk(&loaded_b, ctx2, None))],
        )
        .unwrap();
    drop(backend2);

    // Session 3 (R3): yet another order; both untouched R1 chunk A and R2 chunk B remap cleanly.
    let reg3 = test_registry(
        br#"{"states":[
            ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
            ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}],
            ["minecraft:oak_planks",false,false,"",{"id":"minecraft:oak_planks"}],
            ["minecraft:chest",false,false,"",{"id":"minecraft:chest"}],
            ["minecraft:trial_spawner",false,false,"",{"id":"minecraft:trial_spawner"}],
            ["minecraft:comparator",false,false,"",{"id":"minecraft:comparator"}]
        ],"defaults":{"minecraft:air":0,"minecraft:stone":1,"minecraft:oak_planks":2,"minecraft:chest":3,"minecraft:trial_spawner":4,"minecraft:comparator":5}}"#,
    );
    let biomes3 = test_biomes(&["forest", "plains", "desert"]);
    let ctx3 = BackendContext {
        registry: &reg3,
        biomes: &biomes3,
        tables: None,
        shape: SHAPE,
    };

    let backend3 = open(vfs);
    let BackendChunk::Chunk(mut a3) = backend3
        .load_chunk(TARGET.0, TARGET.1, &ctx3)
        .unwrap()
        .unwrap()
    else {
        panic!("expected native chunk");
    };
    assert_eq!(a3.sections[0].blocks.get(0), 3); // chest
    assert_eq!(a3.sections[0].blocks.get(1), 5); // comparator
    assert_eq!(a3.sections[1].blocks.get(7), 4); // trial_spawner

    let BackendChunk::Chunk(b3) = backend3
        .load_chunk(ANCHOR.0, ANCHOR.1, &ctx3)
        .unwrap()
        .unwrap()
    else {
        panic!("expected native chunk");
    };
    assert_eq!(b3.sections[0].blocks.get(0), 1); // stone
    assert_eq!(b3.sections[0].blocks.get(1), 4); // trial_spawner
    assert_eq!(b3.sections[0].blocks.get(2), 2); // oak_planks

    // Saving remapped chunk A under R3 replaces the R1 base + drops the old R1 delta.
    Arc::make_mut(&mut a3.sections[0]).blocks.set(3, 2); // oak_planks
    backend3
        .write("region", &[(TARGET, BackendRecord::Chunk(&a3, ctx3, None))])
        .unwrap();
    assert!(!backend3.store.contains_key(part(TARGET)).unwrap());
}

#[test]
fn power_cut_never_leaves_native_chunk_without_its_registry_map() {
    let reg2 = test_registry(
        br#"{"states":[
            ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
            ["minecraft:trial_spawner",false,false,"",{"id":"minecraft:trial_spawner"}],
            ["minecraft:comparator",false,false,"",{"id":"minecraft:comparator"}],
            ["minecraft:chest",false,false,"",{"id":"minecraft:chest"}],
            ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}]
        ],"defaults":{"minecraft:air":0,"minecraft:trial_spawner":1,"minecraft:comparator":2,"minecraft:chest":3,"minecraft:stone":4}}"#,
    );
    let biomes2 = test_biomes(&["desert", "plains"]);
    let ctx2 = BackendContext {
        registry: &reg2,
        biomes: &biomes2,
        tables: None,
        shape: SHAPE,
    };

    let mut sample = chunk(TARGET, 77);
    Arc::make_mut(&mut sample.sections[0]).blocks.set(0, 2); // chest
    Arc::make_mut(&mut sample.sections[0]).blocks.set(1, 1); // stone

    let mut acknowledged = 0usize;
    let mut interrupted = 0usize;
    for offset in 1..60u64 {
        for (i, mode) in [Crash::LoseAll, Crash::KeepAll, Crash::Random]
            .into_iter()
            .enumerate()
        {
            let mut rng = Rng::new(offset * 10 + i as u64);
            let vfs = Arc::new(SimVfs::default());
            let backend = open(vfs.clone());
            vfs.lose_power_after(offset);
            let ok = backend
                .write(
                    "region",
                    &[(TARGET, BackendRecord::Chunk(&sample, context(), None))],
                )
                .is_ok();
            if ok {
                acknowledged += 1;
            } else {
                interrupted += 1;
            }
            vfs.lose_power_after(0);
            drop(backend);

            let replay = open(Arc::new(vfs.crash(mode, &mut rng)));
            match replay.load_chunk(TARGET.0, TARGET.1, &ctx2).unwrap() {
                None => assert!(!ok, "acknowledged write lost at offset {offset}, {mode:?}"),
                Some(BackendChunk::Chunk(loaded)) => {
                    assert_eq!(loaded.sections[0].blocks.get(0), 3); // chest in reg2
                    assert_eq!(loaded.sections[0].blocks.get(1), 4); // stone in reg2
                }
                Some(BackendChunk::Tag(_)) => panic!("expected native chunk"),
            }
        }
    }
    assert!(acknowledged > 0 && interrupted > 0);
}

#[cfg(unix)]
#[test]
fn registry_store_refuses_symlinks_and_reads_read_only_maps() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = tempfile::tempdir().unwrap();
    let store_root = dir.path().join(STORE_DIR);
    std::fs::create_dir_all(&store_root).unwrap();
    let outside = dir.path().join("outside.txt");
    std::fs::write(&outside, b"do not touch").unwrap();

    let ctx1 = context();
    let [blocks_hash, _, _] = ChunkCodec::new(Codec::default())
        .table_hashes(&ctx1)
        .unwrap();
    let map_name = format!("reg.blocks.{blocks_hash:016x}.bin");
    let tmp_path = store_root.join(format!(".{map_name}.tmp"));
    symlink(&outside, &tmp_path).unwrap();

    let vfs: Arc<dyn Vfs> = Arc::new(RealVfs::new(SyncMode::None));
    let backend = NativeBackend::open(vfs.clone(), &store_root, SHAPE, Arc::default()).unwrap();
    let mut sample = chunk(TARGET, 11);
    Arc::make_mut(&mut sample.sections[0]).blocks.set(0, 2); // chest
    backend
        .write(
            "region",
            &[(TARGET, BackendRecord::Chunk(&sample, ctx1, None))],
        )
        .unwrap();
    drop(backend);

    // Planting a symlink at the temporary staging path must not truncate or overwrite its target.
    assert_eq!(std::fs::read(&outside).unwrap(), b"do not touch");

    // Make the persisted block map read-only and verify read-only remapping succeeds without write access.
    let map_path = store_root.join(&map_name);
    let mut perms = std::fs::metadata(&map_path).unwrap().permissions();
    perms.set_mode(0o444);
    std::fs::set_permissions(&map_path, perms).unwrap();

    let reg2 = test_registry(
        br#"{"states":[
            ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
            ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}],
            ["minecraft:trial_spawner",false,false,"",{"id":"minecraft:trial_spawner"}],
            ["minecraft:chest",false,false,"",{"id":"minecraft:chest"}],
            ["minecraft:comparator",false,false,"",{"id":"minecraft:comparator"}]
        ],"defaults":{"minecraft:air":0,"minecraft:stone":1,"minecraft:trial_spawner":2,"minecraft:chest":3,"minecraft:comparator":4}}"#,
    );
    let ctx2 = BackendContext {
        registry: &reg2,
        ..context()
    };
    let ro_options = SectorOptions {
        read_only: true,
        ..SectorOptions::default()
    };
    let ro_store = SectorStore::open(vfs.clone(), &store_root, ro_options).unwrap();
    let ro_backend = NativeBackend::from_store(
        ro_store,
        vfs.clone(),
        &store_root,
        SHAPE,
        Arc::default(),
        true,
    );
    let BackendChunk::Chunk(loaded) = ro_backend
        .load_chunk(TARGET.0, TARGET.1, &ctx2)
        .unwrap()
        .unwrap()
    else {
        panic!("expected native chunk");
    };
    assert_eq!(loaded.sections[0].blocks.get(0), 3); // chest in reg2
    drop(ro_backend);

    // Replacing the map file with a symlink must be refused on load.
    let mut rw_perms = std::fs::metadata(&map_path).unwrap().permissions();
    rw_perms.set_mode(0o644);
    std::fs::set_permissions(&map_path, rw_perms).unwrap();
    std::fs::remove_file(&map_path).unwrap();
    symlink(&outside, &map_path).unwrap();

    let ro_store = SectorStore::open(vfs.clone(), &store_root, ro_options).unwrap();
    let ro_backend =
        NativeBackend::from_store(ro_store, vfs, &store_root, SHAPE, Arc::default(), true);
    let Err(error) = ro_backend.load_chunk(TARGET.0, TARGET.1, &ctx2) else {
        panic!("expected symlinked map file to be refused");
    };
    let err = error.to_string();
    assert!(
        err.contains("not a regular file"),
        "expected regular-file error, got: {err}"
    );
}

#[test]
fn carrier_recovery_round_trips_assemble_disassemble_and_write_failure_on_native_backend() {
    use horizon_client_lib::{
        carrier_store::{
            BackendRecovery, CellImage, OpKind, Opened, Operation, OperationCell, RecoveryRefused,
            RegistryStates, Store, encode_operation, in_use_flag, recover_with,
        },
        save::SaveTables,
    };
    use horizon_world::carrier::{
        codec as carrier_codec,
        model::{Carrier, Cell, LocalPos},
    };

    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fs::create_dir_all(world.join("data")).unwrap();
    save::write_dat(
        &world.join(save::NATIVE_LEVEL),
        Tag::compound([(
            "Data",
            Tag::compound([("DataVersion", Tag::Int(DATA_VERSION))]),
        )]),
    )
    .unwrap();
    save::write_native_guard(world).unwrap();

    let ctx = conversion::tables();
    let tables = Arc::new(SaveTables::new(&Assets {
        registry: ctx.registry.clone(),
        properties: Properties::for_tests(&[
            (true, false, false, false),
            (false, false, true, true),
            (false, false, true, true),
            (false, false, true, true),
            (false, false, true, true),
        ]),
        material_states: [BlockStateId(0); 6],
        blocks_fluid_flow: Default::default(),
    }));
    let vfs = Arc::new(SimVfs::new());
    let backend = open(vfs.clone());

    let y = 0;
    let moved_pos = (TARGET.0 * 16, y, TARGET.1 * 16);
    let kept_pos = (TARGET.0 * 16 + 2, y, TARGET.1 * 16);
    let mut moved_slots = vec![None; 27];
    moved_slots[0] = Some(ItemStack::new("minecraft:stone", 5));
    let mut kept_slots = vec![None; 27];
    kept_slots[1] = Some(ItemStack::new("minecraft:stone", 9));

    let mut original = chunk(TARGET, 21);
    original.set(0, y, 0, 2); // minecraft:chest
    original.set(2, y, 0, 2); // unrelated minecraft:chest
    original.set_revised_block_entities(
        vec![
            (moved_pos, BlockEntity::Chest(moved_slots.clone())),
            (kept_pos, BlockEntity::Chest(kept_slots.clone())),
        ],
        [None, None],
    );
    backend
        .write(
            "region",
            &[(
                TARGET,
                BackendRecord::Chunk(&original, conversion::tables(), None),
            )],
        )
        .unwrap();

    // Extract the canonical encoded chest NBT from the saved chunk so the carrier witness matches.
    let encoded_chunk =
        save::encode_with(&original, ctx.registry, ctx.biomes, Some(&tables), SHAPE);
    let Tag::List(entities) = encoded_chunk.tag.get("block_entities").unwrap() else {
        panic!("expected block_entities");
    };
    let chest_entity = entities
        .iter()
        .find(|tag| {
            tag.get("x") == Some(&Tag::Int(moved_pos.0))
                && tag.get("y") == Some(&Tag::Int(moved_pos.1))
                && tag.get("z") == Some(&Tag::Int(moved_pos.2))
        })
        .unwrap()
        .clone();
    let chest_bytes = write_named(
        &NamedTag {
            name: "".into(),
            tag: chest_entity.clone(),
        },
        Limits::saved(),
    )
    .unwrap();

    // First use on a native world writes the flag into level.horizon.dat.
    let mut store = Store::first_use(world, true).unwrap();
    assert!(in_use_flag(world));

    let states = RegistryStates::new(ctx.registry);
    let chest_image = CellImage {
        name: "minecraft:chest".into(),
        properties: Vec::new(),
        entity: Some(chest_entity),
    };
    let air_image = CellImage {
        name: "minecraft:air".into(),
        properties: Vec::new(),
        entity: None,
    };

    // 1. Assemble crash before chunk flush: recovery removes moved chest, keeps unrelated chest.
    let transform = horizon_world::carrier::contact::RigidTransform::identity_at(
        horizon_core::geometry::Vec3::new(0.0, 0.0, 0.0),
    )
    .unwrap();
    let carrier = Carrier::new(
        77,
        1,
        0,
        transform,
        vec![
            Cell::new(
                LocalPos::new(0, 0, 0),
                "minecraft:chest",
                Vec::new(),
                Some(chest_bytes),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    store
        .write_carrier(77, 1, &carrier_codec::encode(&carrier).unwrap())
        .unwrap();
    let op_id = store
        .begin(OpKind::Assemble, 77, 1, "minecraft:overworld")
        .unwrap();
    let assemble_op = Operation {
        op_id,
        kind: OpKind::Assemble,
        uuid: 77,
        generation: 1,
        dimension: "minecraft:overworld".into(),
        cells: vec![OperationCell {
            world: [moved_pos.0, moved_pos.1, moved_pos.2],
            local: [0, 0, 0],
            before: chest_image.clone(),
            after: air_image.clone(),
        }],
    };
    store
        .write_operation(op_id, &encode_operation(&assemble_op).unwrap())
        .unwrap();

    let mut recovery =
        BackendRecovery::new(&backend, ctx.registry, ctx.biomes, tables.clone(), SHAPE);
    let report = recover_with(&mut store, &mut recovery, &states, "minecraft:overworld").unwrap();
    assert_eq!(report.applied, 1);
    assert_eq!(report.verified, 0);
    assert!(store.journal().in_progress.is_none());
    assert!(store.journal().lists(77, 1));

    // Verify native record format is preserved, moved chest is air, unrelated chest is untouched.
    let raw = backend
        .store
        .read(Key::chunk(TARGET.0, TARGET.1))
        .unwrap()
        .unwrap();
    assert!(is_native_record(&raw));
    let BackendChunk::Chunk(after_assemble) = backend
        .load_chunk(TARGET.0, TARGET.1, &ctx)
        .unwrap()
        .unwrap()
    else {
        panic!("expected native chunk");
    };
    assert_eq!(after_assemble.block(0, y, 0), BlockStateId(0)); // air
    assert_eq!(after_assemble.block(2, y, 0), BlockStateId(2)); // unrelated chest
    assert!(
        after_assemble
            .block_entities
            .iter()
            .all(|(pos, _)| *pos != moved_pos)
    );
    assert!(
        after_assemble
            .block_entities
            .iter()
            .any(|(pos, entity)| *pos == kept_pos
                && matches!(entity, BlockEntity::Chest(slots) if *slots == kept_slots))
    );

    // 2. Disassemble with simulated native write failure must refuse and leave journal uncommitted.
    let dis_op_id = store
        .begin(OpKind::Disassemble, 77, 1, "minecraft:overworld")
        .unwrap();
    let disassemble_op = Operation {
        op_id: dis_op_id,
        kind: OpKind::Disassemble,
        uuid: 77,
        generation: 1,
        dimension: "minecraft:overworld".into(),
        cells: vec![OperationCell {
            world: [moved_pos.0, moved_pos.1, moved_pos.2],
            local: [0, 0, 0],
            before: air_image.clone(),
            after: chest_image.clone(),
        }],
    };
    store
        .write_operation(dis_op_id, &encode_operation(&disassemble_op).unwrap())
        .unwrap();

    vfs.set_faults(FaultPlan {
        ops: Op::Write.bit(),
        nth: 1,
        repeat: 1,
        sync_lands: 0,
        ..FaultPlan::NONE
    });
    let mut failing =
        BackendRecovery::new(&backend, ctx.registry, ctx.biomes, tables.clone(), SHAPE);
    assert!(matches!(
        recover_with(&mut store, &mut failing, &states, "minecraft:overworld"),
        Err(RecoveryRefused::Io(_))
    ));
    assert!(store.journal().in_progress.is_some());
    vfs.set_faults(FaultPlan::NONE);
    drop(backend);

    // 3. Reopen native store and retry disassemble recovery: chest + items return, journal commits.
    let reopened = open(vfs);
    let Opened::Live(mut reopened_store) = Store::open(world).unwrap() else {
        panic!("expected live carrier store");
    };
    let mut recovery =
        BackendRecovery::new(&reopened, ctx.registry, ctx.biomes, tables.clone(), SHAPE);
    let report = recover_with(
        &mut reopened_store,
        &mut recovery,
        &states,
        "minecraft:overworld",
    )
    .unwrap();
    assert_eq!(report.applied, 1);
    assert_eq!(report.verified, 0);
    assert!(reopened_store.journal().in_progress.is_none());
    assert!(reopened_store.journal().tombstoned(77, 1));

    let BackendChunk::Chunk(after_disassemble) = reopened
        .load_chunk(TARGET.0, TARGET.1, &ctx)
        .unwrap()
        .unwrap()
    else {
        panic!("expected native chunk");
    };
    assert_eq!(after_disassemble.block(0, y, 0), BlockStateId(2)); // chest restored
    assert!(
        after_disassemble
            .block_entities
            .iter()
            .any(|(pos, entity)| *pos == moved_pos
                && matches!(entity, BlockEntity::Chest(slots) if *slots == moved_slots))
    );
    assert!(
        after_disassemble
            .block_entities
            .iter()
            .any(|(pos, entity)| *pos == kept_pos
                && matches!(entity, BlockEntity::Chest(slots) if *slots == kept_slots))
    );

    // 4. Crash between chunk write and journal commit (chunk already holds after-image): verified only.
    let noop_op_id = reopened_store
        .begin(OpKind::Assemble, 78, 1, "minecraft:overworld")
        .unwrap();
    let stone_image = CellImage {
        name: "minecraft:stone".into(),
        properties: Vec::new(),
        entity: None,
    };
    let carrier78 = Carrier::new(
        78,
        1,
        0,
        transform,
        vec![Cell::new(LocalPos::new(0, 0, 0), "minecraft:stone", Vec::new(), None).unwrap()],
    )
    .unwrap();
    reopened_store
        .write_carrier(78, 1, &carrier_codec::encode(&carrier78).unwrap())
        .unwrap();
    let already_applied = Operation {
        op_id: noop_op_id,
        kind: OpKind::Assemble,
        uuid: 78,
        generation: 1,
        dimension: "minecraft:overworld".into(),
        cells: vec![OperationCell {
            world: [moved_pos.0, moved_pos.1, moved_pos.2],
            local: [0, 0, 0],
            before: stone_image,
            after: chest_image,
        }],
    };
    reopened_store
        .write_operation(noop_op_id, &encode_operation(&already_applied).unwrap())
        .unwrap();
    let mut verify_only = BackendRecovery::new(&reopened, ctx.registry, ctx.biomes, tables, SHAPE);
    let report = recover_with(
        &mut reopened_store,
        &mut verify_only,
        &states,
        "minecraft:overworld",
    )
    .unwrap();
    assert_eq!(report.applied, 0);
    assert_eq!(report.verified, 1);
    assert!(reopened_store.journal().in_progress.is_none());
}

#[test]
fn carrier_recovery_preserves_mixed_block_biomes_and_provenance_stack_ids() {
    use horizon_client_lib::{
        carrier_store::{
            BackendRecovery, CellImage, OpKind, Operation, OperationCell, RegistryStates, Store,
            encode_operation, recover_with,
        },
        chunk::BLOCK_BIOME_STRATEGY,
        save::SaveTables,
    };
    use horizon_core::paletted::PalettedContainer;
    use horizon_world::carrier::{
        codec as carrier_codec,
        model::{Carrier, Cell, LocalPos},
    };

    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fs::create_dir_all(world.join("data")).unwrap();
    save::write_dat(
        &world.join(save::NATIVE_LEVEL),
        Tag::compound([(
            "Data",
            Tag::compound([("DataVersion", Tag::Int(DATA_VERSION))]),
        )]),
    )
    .unwrap();
    save::write_native_guard(world).unwrap();

    // Two biomes so the saved section carries a mixed 4,096-entry block-biome palette.
    let biome_dir = tempfile::tempdir().unwrap();
    let biome_path = biome_dir.path().join("data/minecraft/worldgen/biome");
    fs::create_dir_all(&biome_path).unwrap();
    fs::write(biome_path.join("plains.json"), "{}").unwrap();
    fs::write(biome_path.join("desert.json"), "{}").unwrap();
    let biomes = Arc::new(
        Biomes::load_for_server(&ResourceRoot::directory(biome_dir.path().to_path_buf())).unwrap(),
    );
    let plains = u32::from(biomes.id("minecraft:plains"));
    let desert = u32::from(biomes.id("minecraft:desert"));
    assert_ne!(plains, desert);

    let (registry, _) = fixture_tables();
    let tables = Arc::new(SaveTables::new(&Assets {
        registry: registry.clone(),
        properties: Properties::for_tests(&[
            (true, false, false, false),
            (false, false, true, true),
            (false, false, true, true),
            (false, false, true, true),
            (false, false, true, true),
        ]),
        material_states: [BlockStateId(0); 6],
        blocks_fluid_flow: Default::default(),
    }));
    let ctx = || BackendContext {
        registry,
        biomes: &biomes,
        tables: Some(&tables),
        shape: SHAPE,
    };

    let vfs = Arc::new(SimVfs::new());
    let backend = open(vfs);
    let y = 0;
    let moved_pos = (TARGET.0 * 16, y, TARGET.1 * 16);
    let kept_pos = (TARGET.0 * 16 + 3, y, TARGET.1 * 16);
    let tracked_id = StackId::from_raw(0x1234_5678_9abc_def0);

    let mut original = chunk(TARGET, 33);
    original.set(0, y, 0, 1); // minecraft:stone
    original.set(3, y, 0, 2); // unrelated minecraft:chest with tracked StackId
    original.set_revised_block_entities(vec![(kept_pos, provenance_chest(tracked_id))], [None]);
    let blending_tag =
        Tag::compound([("min_section", Tag::Int(-4)), ("max_section", Tag::Int(20))]);
    Arc::make_mut(original.saved.get_or_insert_default())
        .root
        .insert("blending_data".into(), blending_tag.clone());

    let section_idx = ((y - original.min_y()) >> 4) as usize;
    let biome_values: [u32; 4096] =
        std::array::from_fn(|index| if index % 2 == 0 { plains } else { desert });
    Arc::make_mut(&mut original.sections[section_idx]).biomes =
        PalettedContainer::from_values(BLOCK_BIOME_STRATEGY, &biome_values);

    provenance::with_disk_codec(|| {
        backend
            .write(
                "region",
                &[(TARGET, BackendRecord::Chunk(&original, ctx(), None))],
            )
            .unwrap();
    });

    let mut store = Store::first_use(world, true).unwrap();
    let transform = horizon_world::carrier::contact::RigidTransform::identity_at(
        horizon_core::geometry::Vec3::new(0.0, 0.0, 0.0),
    )
    .unwrap();
    let carrier = Carrier::new(
        88,
        1,
        0,
        transform,
        vec![Cell::new(LocalPos::new(0, 0, 0), "minecraft:stone", Vec::new(), None).unwrap()],
    )
    .unwrap();
    store
        .write_carrier(88, 1, &carrier_codec::encode(&carrier).unwrap())
        .unwrap();
    let op_id = store
        .begin(OpKind::Assemble, 88, 1, "minecraft:overworld")
        .unwrap();
    let op = Operation {
        op_id,
        kind: OpKind::Assemble,
        uuid: 88,
        generation: 1,
        dimension: "minecraft:overworld".into(),
        cells: vec![OperationCell {
            world: [moved_pos.0, moved_pos.1, moved_pos.2],
            local: [0, 0, 0],
            before: CellImage {
                name: "minecraft:stone".into(),
                properties: Vec::new(),
                entity: None,
            },
            after: CellImage {
                name: "minecraft:air".into(),
                properties: Vec::new(),
                entity: None,
            },
        }],
    };
    store
        .write_operation(op_id, &encode_operation(&op).unwrap())
        .unwrap();

    let states = RegistryStates::new(registry);
    let mut recovery = BackendRecovery::new(&backend, registry, &biomes, tables.clone(), SHAPE)
        .with_provenance(true);
    let report = recover_with(&mut store, &mut recovery, &states, "minecraft:overworld").unwrap();
    assert_eq!(report.applied, 1);
    assert!(store.journal().in_progress.is_none());

    let loaded = provenance::with_disk_codec(|| {
        let BackendChunk::Chunk(loaded) = backend
            .load_chunk(TARGET.0, TARGET.1, &ctx())
            .unwrap()
            .unwrap()
        else {
            panic!("expected native chunk");
        };
        loaded
    });
    assert_eq!(loaded.block(0, y, 0), BlockStateId(0)); // stone -> air
    assert_eq!(loaded.sections[section_idx].biomes.get(0), plains);
    assert_eq!(loaded.sections[section_idx].biomes.get(1), desert);
    assert_eq!(loaded.sections[section_idx].biomes.get(4095), desert);
    let kept = loaded
        .block_entities
        .iter()
        .find_map(|(pos, entity)| (*pos == kept_pos).then_some(entity))
        .expect("unrelated chest must survive");
    let BlockEntity::Chest(slots) = kept else {
        panic!("expected chest");
    };
    assert_eq!(slots[0].as_ref().unwrap().stack_id, tracked_id);
    assert!(
        loaded
            .saved
            .as_deref()
            .is_some_and(|saved| saved.root.get(&"blending_data".into()) == Some(&blending_tag)),
        "existing saved blending_data must survive recovery rewrite"
    );

    // A native record carrying legacy inline entities must be strictly refused before rewriting.
    let mut bad_chunk = chunk(ANCHOR, 44);
    bad_chunk.set(0, y, 0, 1);
    Arc::make_mut(bad_chunk.saved.get_or_insert_default())
        .root
        .insert(
            "entities".into(),
            Tag::List(vec![Tag::compound([(
                "id",
                Tag::String("minecraft:pig".into()),
            )])]),
        );
    backend
        .write(
            "region",
            &[(ANCHOR, BackendRecord::Chunk(&bad_chunk, ctx(), None))],
        )
        .unwrap();
    let bad_pos = (ANCHOR.0 * 16, y, ANCHOR.1 * 16);
    let carrier89 = Carrier::new(
        89,
        1,
        0,
        transform,
        vec![Cell::new(LocalPos::new(0, 0, 0), "minecraft:stone", Vec::new(), None).unwrap()],
    )
    .unwrap();
    store
        .write_carrier(89, 1, &carrier_codec::encode(&carrier89).unwrap())
        .unwrap();
    let bad_op_id = store
        .begin(OpKind::Assemble, 89, 1, "minecraft:overworld")
        .unwrap();
    let bad_op = Operation {
        op_id: bad_op_id,
        kind: OpKind::Assemble,
        uuid: 89,
        generation: 1,
        dimension: "minecraft:overworld".into(),
        cells: vec![OperationCell {
            world: [bad_pos.0, bad_pos.1, bad_pos.2],
            local: [0, 0, 0],
            before: CellImage {
                name: "minecraft:stone".into(),
                properties: Vec::new(),
                entity: None,
            },
            after: CellImage {
                name: "minecraft:air".into(),
                properties: Vec::new(),
                entity: None,
            },
        }],
    };
    store
        .write_operation(bad_op_id, &encode_operation(&bad_op).unwrap())
        .unwrap();
    let mut strict_recovery =
        BackendRecovery::new(&backend, registry, &biomes, tables, SHAPE).with_provenance(true);
    let Err(err) = recover_with(
        &mut store,
        &mut strict_recovery,
        &states,
        "minecraft:overworld",
    ) else {
        panic!("legacy inline entities in a native chunk must refuse recovery");
    };
    assert!(
        err.to_string().contains("legacy inline entities"),
        "unexpected error: {err}"
    );
    assert!(store.journal().in_progress.is_some());
}
