use super::{
    TARGET,
    conversion::{
        ENTITY, ENTITY_FILE, FULL_FILE, POI, POI_FILE, PROTO, PROTO_FILE, read, tables, tag, write,
    },
    install_once,
};
use crate::{
    STORE_DIR,
    convert::{
        self, DimensionOutcome, Format, LEVEL_ANVIL_BACKUP, LEVEL_NATIVE_BACKUP, Options, Phase,
        WorldContext, WorldReport, convert_world,
    },
    factory,
};
use horizon_chunk_store::sim::Rng;
use horizon_client_lib::{
    chunk::{Chunk, LevelShape, LevelShapes, SavedProto},
    containers::BlockEntity,
    save::{self, BackendChunk, BackendContext, SessionLock},
};
use horizon_core::{
    nbt::{JavaString, Limits, NamedTag, Tag},
    position::BlockPos,
    ticks::{SavedTick, TickPriority, TickTypeId},
    version::DATA_VERSION,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

const DIMS: [(&str, LevelShape); 3] = [
    ("minecraft:overworld", LevelShape::OVERWORLD),
    ("minecraft:the_nether", LevelShape::NETHER),
    ("mod:realm/deep", LevelShape::OVERWORLD),
];

fn world_context() -> (WorldContext<'static>, LevelShapes) {
    static VANILLA: LevelShapes = LevelShapes::VANILLA;
    let base = tables();
    let ctx = WorldContext {
        registry: base.registry,
        biomes: base.biomes,
        tables: base.tables.unwrap(),
        shapes: &VANILLA,
    };
    (ctx, LevelShapes::VANILLA)
}

fn shaped_chunk(shape: LevelShape, pos: (i32, i32), seed: u64) -> Chunk {
    let mut chunk = Chunk::with_layout(pos.0, pos.1, shape.column());
    let mut random = Rng::new(seed);
    let min_section = shape.min_y.div_euclid(16);
    let max_section = (shape.min_y + shape.height).div_euclid(16);
    let base_section = chunk.min_y().div_euclid(16);
    for (idx, section) in chunk.sections.iter_mut().enumerate() {
        let section_y = base_section + idx as i32;
        if !(min_section..max_section).contains(&section_y) {
            continue;
        }
        let blocks = &mut Arc::make_mut(section).blocks;
        for index in 0..4096 {
            blocks.set(index, (random.next_u64() & 1) as u32);
        }
    }
    let y = shape.min_y;
    let old = chunk.block(0, y, 0).0;
    chunk.set(0, y, 0, old ^ 1);
    Arc::make_mut(chunk.saved.get_or_insert_with(Default::default)).last_update = seed as i64;
    chunk
}

fn fixture_dimension(root: &Path, shape: LevelShape, seed: u64) -> [NamedTag; 4] {
    let base = tables();
    let mut full = shaped_chunk(shape, TARGET, seed);
    let y = shape.min_y;
    let pos = (TARGET.0 * 16, y, TARGET.1 * 16);
    full.set(0, y, 0, 2);
    full.set_revised_block_entities(vec![(pos, BlockEntity::Chest(vec![None; 27]))], [None]);
    let extras = Arc::make_mut(full.saved.get_or_insert_with(Default::default));
    extras.block_ticks.push(SavedTick {
        kind: TickTypeId(1),
        pos: BlockPos::new(pos.0, pos.1, pos.2),
        delay: 8,
        priority: TickPriority::Normal,
    });
    extras.fluid_ticks.push(SavedTick {
        kind: TickTypeId(2),
        pos: BlockPos::new(pos.0, pos.1, pos.2),
        delay: 3,
        priority: TickPriority::Normal,
    });
    let full = save::encode_with(&full, base.registry, base.biomes, base.tables, shape);
    let proto = save::encode_proto(
        &SavedProto {
            column: shaped_chunk(shape, PROTO, seed + 1),
            decorated: true,
            block_entities: Vec::new(),
            entities: Vec::new(),
            noise_biomes: None,
            retrogen: None,
            terrain_pending: false,
            item_registry: None,
        },
        base.registry,
        base.biomes,
        base.tables,
        shape,
    );
    let entity = tag([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("Position", Tag::IntArray(vec![ENTITY.0, ENTITY.1])),
        (
            "Entities",
            Tag::List(vec![Tag::compound([(
                "id",
                Tag::String("minecraft:pig".into()),
            )])]),
        ),
    ]);
    let poi = tag([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        (
            "Sections",
            Tag::compound([("0", Tag::compound([("Valid", Tag::Byte(1))]))]),
        ),
    ]);
    for (file, pos, record) in [
        (FULL_FILE, TARGET, &full),
        (PROTO_FILE, PROTO, &proto),
        (ENTITY_FILE, ENTITY, &entity),
        (POI_FILE, POI, &poi),
    ] {
        write(root, file, pos, record);
    }
    [full, proto, entity, poi]
}

fn fixture_world(world: &Path) -> (Vec<u8>, Vec<(&'static str, LevelShape, [NamedTag; 4])>) {
    let mut level = save::Level {
        name: "Multi-dim test".into(),
        seed: 42,
        ..Default::default()
    };
    level.write(world).unwrap();
    // Write a second time so level.dat_old exists, exercising its removal on Anvil -> native.
    level.write(world).unwrap();
    assert!(world.join("level.dat_old").is_file());
    let original_level_bytes = fs::read(world.join("level.dat")).unwrap();
    let mut expected = Vec::new();
    for (idx, &(id, shape)) in DIMS.iter().enumerate() {
        let dir = save::dimension_dir(world, id);
        let records = fixture_dimension(&dir, shape, (idx as u64 + 1) * 10);
        expected.push((id, shape, records));
    }
    (original_level_bytes, expected)
}

fn verify_native_records(world: &Path, expected: &[(&'static str, LevelShape, [NamedTag; 4])]) {
    let open = factory();
    let base = tables();
    for (id, shape, [full, proto, entity, poi]) in expected {
        let dir = save::dimension_dir(world, id);
        let backend = open(world, &dir, *shape).unwrap().unwrap();
        let ctx = BackendContext {
            registry: base.registry,
            biomes: base.biomes,
            tables: base.tables,
            shape: *shape,
        };
        let loaded_full = match backend.load_chunk(TARGET.0, TARGET.1, &ctx).unwrap() {
            Some(BackendChunk::Chunk(chunk)) => {
                save::encode_with(&chunk, ctx.registry, ctx.biomes, ctx.tables, *shape)
            }
            _ => panic!("{id}: expected native chunk"),
        };
        assert_eq!(&loaded_full, full, "{id} full chunk");
        let loaded_proto = match backend.load_chunk(PROTO.0, PROTO.1, &ctx).unwrap() {
            Some(BackendChunk::Tag(tag)) => tag,
            _ => panic!("{id}: expected proto NBT"),
        };
        assert_eq!(&loaded_proto, proto, "{id} proto chunk");
        assert_eq!(
            backend
                .read_tag("entities", ENTITY.0, ENTITY.1)
                .unwrap()
                .as_ref(),
            Some(entity),
            "{id} entities"
        );
        assert_eq!(
            backend.read_tag("poi", POI.0, POI.1).unwrap().as_ref(),
            Some(poi),
            "{id} poi"
        );
    }
}

fn verify_anvil_records(world: &Path, expected: &[(&'static str, LevelShape, [NamedTag; 4])]) {
    for (id, _, [full, proto, entity, poi]) in expected {
        let dir = save::dimension_dir(world, id);
        assert_eq!(&read(&dir, FULL_FILE, TARGET), full, "{id} full chunk");
        assert_eq!(&read(&dir, PROTO_FILE, PROTO), proto, "{id} proto chunk");
        assert_eq!(&read(&dir, ENTITY_FILE, ENTITY), entity, "{id} entities");
        assert_eq!(&read(&dir, POI_FILE, POI), poi, "{id} poi");
    }
}

fn run_world(world: &Path, into: Format) -> WorldReport {
    let (ctx, _) = world_context();
    convert_world(world, into, &ctx, Options::default(), |_| {}).unwrap()
}

fn fail_world(world: &Path, into: Format, expected_substr: &str) {
    let (ctx, _) = world_context();
    let error = convert_world(world, into, &ctx, Options::default(), |_| {})
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(expected_substr),
        "expected error containing {expected_substr:?}, got: {error}"
    );
}

#[test]
fn convert_world_round_trip_preserves_all_dimensions_and_metadata_bytes() {
    install_once();
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let (original_level_bytes, expected) = fixture_world(world);

    let (ctx, _) = world_context();
    let mut seen_dims = BTreeSet::new();
    let mut saw_write = false;
    let mut saw_verify = false;
    let to_native = convert_world(world, Format::Native, &ctx, Options::default(), |p| {
        seen_dims.insert(p.dimension.to_owned());
        match p.progress.phase {
            Phase::Write => saw_write = true,
            Phase::Verify => saw_verify = true,
        }
    })
    .unwrap();
    assert!(saw_write && saw_verify);
    assert_eq!(
        seen_dims,
        DIMS.iter().map(|(id, _)| (*id).to_owned()).collect()
    );
    assert_eq!(to_native.dimensions.len(), 3);
    assert!(
        to_native
            .dimensions
            .iter()
            .all(|d| matches!(d.outcome, DimensionOutcome::Converted(_)))
    );
    assert_eq!(to_native.totals().native_chunks, 3);
    assert_eq!(to_native.totals().nbt_chunks, 3);
    assert_eq!(to_native.totals().entities, 3);
    assert_eq!(to_native.totals().poi, 3);
    assert_eq!(to_native.verified(), 12);

    assert!(!world.join(save::CONVERT_JOURNAL).exists());
    assert!(!world.join("level.dat_old").exists());
    assert!(save::is_native_world(world));
    assert!(save::validate_native_guard(world).is_ok());
    assert_eq!(
        fs::read(world.join(save::NATIVE_LEVEL)).unwrap(),
        original_level_bytes
    );
    assert_eq!(
        fs::read(world.join(LEVEL_ANVIL_BACKUP)).unwrap(),
        original_level_bytes
    );
    for (id, _, _) in &expected {
        let dim = save::dimension_dir(world, id);
        assert!(dim.join(STORE_DIR).is_dir());
        assert!(dim.join("chunks.anvil.backup").is_dir());
        assert!(!dim.join("region").exists());
    }
    verify_native_records(world, &expected);

    let to_anvil = run_world(world, Format::Anvil);
    assert_eq!(to_anvil.verified(), 12);
    assert!(!world.join(save::CONVERT_JOURNAL).exists());
    assert!(!world.join(save::NATIVE_LEVEL).exists());
    assert!(!save::is_native_world(world));
    assert_eq!(
        fs::read(world.join("level.dat")).unwrap(),
        original_level_bytes
    );
    assert_eq!(
        fs::read(world.join(LEVEL_NATIVE_BACKUP)).unwrap(),
        original_level_bytes
    );
    assert_eq!(
        fs::read(world.join(LEVEL_ANVIL_BACKUP)).unwrap(),
        original_level_bytes
    );
    for (id, _, _) in &expected {
        let dim = save::dimension_dir(world, id);
        assert!(!dim.join(STORE_DIR).exists());
        assert!(dim.join("chunks.horizon.backup").is_dir());
        assert!(dim.join("chunks.anvil.backup").is_dir());
        assert!(dim.join("region").is_dir());
    }
    verify_anvil_records(world, &expected);
}

#[test]
fn repeated_world_conversion_preserves_backups_until_they_are_moved() {
    fn snapshot(root: &Path, relative: &Path, entries: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
        for entry in fs::read_dir(root.join(relative)).unwrap() {
            let entry = entry.unwrap();
            let path = relative.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                entries.insert(path.clone(), None);
                snapshot(root, &path, entries);
            } else {
                entries.insert(path, Some(fs::read(entry.path()).unwrap()));
            }
        }
    }

    install_once();
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path().join("world");
    let archive = directory.path().join("archive");
    fs::create_dir(&world).unwrap();
    fs::create_dir(&archive).unwrap();
    fixture_world(&world);
    run_world(&world, Format::Native);
    run_world(&world, Format::Anvil);

    let assert_unchanged_on_refusal = |backup: &Path| {
        let mut before = BTreeMap::new();
        snapshot(&world, Path::new(""), &mut before);
        let (context, _) = world_context();
        let error = convert_world(&world, Format::Native, &context, Options::default(), |_| {})
            .unwrap_err()
            .to_string();
        let backup = backup.canonicalize().unwrap();
        assert!(error.contains(&backup.display().to_string()), "{error}");
        assert!(error.contains("move it aside before retrying"), "{error}");
        let mut after = BTreeMap::new();
        snapshot(&world, Path::new(""), &mut after);
        assert!(before == after, "refused conversion changed the world tree");
    };

    let lock = world.join("session.lock");
    fs::write(&lock, b"existing lock contents").unwrap();
    let level_backup = world.join(LEVEL_ANVIL_BACKUP);
    assert_unchanged_on_refusal(&level_backup);
    fs::rename(&level_backup, archive.join(LEVEL_ANVIL_BACKUP)).unwrap();

    fs::remove_file(lock).unwrap();
    let dim_backup = |id| save::dimension_dir(&world, id).join("chunks.anvil.backup");
    assert_unchanged_on_refusal(&dim_backup("minecraft:overworld"));
    for (index, (id, _)) in DIMS.iter().enumerate() {
        fs::rename(dim_backup(id), archive.join(format!("chunks-{index}"))).unwrap();
    }
    assert_eq!(run_world(&world, Format::Native).verified(), 12);
    assert!(save::validate_native_guard(&world).is_ok());
}

#[test]
fn convert_world_refuses_legacy_layout() {
    for legacy in ["region", "entities", "poi", "DIM-1", "DIM1", STORE_DIR] {
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path();
        fixture_world(world);
        fs::create_dir(world.join(legacy)).unwrap();
        fail_world(world, Format::Native, "legacy world layout");
        assert!(!world.join(save::CONVERT_JOURNAL).exists());
        assert!(!world.join(save::NATIVE_LEVEL).exists());
    }
}

#[test]
fn convert_world_refuses_non_current_data_version_and_incompatible_series() {
    let cases: [(&str, Box<dyn Fn(&mut Tag)>, &str); 6] = [
        (
            "unknown storage version",
            Box::new(|data| {
                if let Tag::Compound(map) = data {
                    map.insert("version".into(), Tag::Int(19131));
                }
            }),
            "unknown storage version",
        ),
        (
            "older DataVersion",
            Box::new(|data| {
                if let Tag::Compound(map) = data {
                    map.insert("DataVersion".into(), Tag::Int(DATA_VERSION - 1));
                }
            }),
            "open the world in Horizon first",
        ),
        (
            "newer DataVersion",
            Box::new(|data| {
                if let Tag::Compound(map) = data {
                    map.insert("DataVersion".into(), Tag::Int(DATA_VERSION + 1));
                }
            }),
            "newer than current DataVersion",
        ),
        (
            "missing DataVersion",
            Box::new(|data| {
                if let Tag::Compound(map) = data {
                    map.remove(&JavaString::from("DataVersion"));
                }
            }),
            "missing DataVersion",
        ),
        (
            "non-main Version.Series",
            Box::new(|data| {
                if let Tag::Compound(map) = data {
                    map.insert(
                        "Version".into(),
                        Tag::compound([
                            ("Series", Tag::String("custom".into())),
                            ("Id", Tag::Int(DATA_VERSION)),
                        ]),
                    );
                }
            }),
            "incompatible world version series",
        ),
        (
            "newer Version.Id",
            Box::new(|data| {
                if let Tag::Compound(map) = data {
                    map.insert(
                        "Version".into(),
                        Tag::compound([
                            ("Series", Tag::String("main".into())),
                            ("Id", Tag::Int(DATA_VERSION + 10)),
                        ]),
                    );
                }
            }),
            "newer than Horizon DataVersion",
        ),
    ];
    for (label, mutate, expected) in &cases {
        // Anvil level.dat check
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path();
        fixture_world(world);
        let mut root = save::read_dat(&world.join("level.dat")).unwrap();
        mutate(root.get_mut("Data").unwrap());
        save::write_level_dat(world, root).unwrap();
        fail_world(world, Format::Native, expected);
        assert!(
            !world.join(save::CONVERT_JOURNAL).exists(),
            "{label} (anvil)"
        );

        // Native level.horizon.dat check
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path();
        fixture_world(world);
        run_world(world, Format::Native);
        let mut root = save::read_dat(&world.join(save::NATIVE_LEVEL)).unwrap();
        mutate(root.get_mut("Data").unwrap());
        save::write_level_dat(world, root).unwrap();
        fail_world(world, Format::Anvil, expected);
        assert!(
            !world.join(save::CONVERT_JOURNAL).exists(),
            "{label} (native)"
        );
    }
}

#[test]
fn convert_world_refuses_already_in_target_format_and_mixed_worlds() {
    // Already Anvil
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    fail_world(world, Format::Anvil, "already in Anvil format");

    // Already Native
    run_world(world, Format::Native);
    fail_world(world, Format::Native, "already in native format");

    // Mixed: Anvil world with one native dimension
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    let nether = save::dimension_dir(world, "minecraft:the_nether");
    fs::create_dir(nether.join(STORE_DIR)).unwrap();
    fs::write(nether.join(STORE_DIR).join("commit.sec"), b"store").unwrap();
    fail_world(world, Format::Native, "mixed world");

    // Mixed: Native world with one Anvil dimension
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    run_world(world, Format::Native);
    let nether = save::dimension_dir(world, "minecraft:the_nether");
    fs::create_dir(nether.join("region")).unwrap();
    fail_world(world, Format::Anvil, "mixed world");
    fail_world(world, Format::Native, "mixed or incomplete native world");

    // Orphaned guard without level.horizon.dat
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    fs::remove_file(world.join("level.dat_old")).unwrap();
    save::write_native_guard(world).unwrap();
    fail_world(world, Format::Native, "orphaned native level.dat guard");
    fail_world(world, Format::Anvil, "mixed or incomplete Anvil world");
}

#[test]
fn convert_world_refuses_open_latched_non_world_and_conflicting_journal() {
    // Open via SessionLock
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    let lock = SessionLock::acquire(world).unwrap();
    fail_world(world, Format::Native, "already open");
    drop(lock);

    // Open native backend in factory
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    run_world(world, Format::Native);
    let open = factory();
    let overworld_dir = save::dimension_dir(world, "minecraft:overworld");
    let nether_dir = save::dimension_dir(world, "minecraft:the_nether");
    let backend = open(world, &overworld_dir, LevelShape::OVERWORLD)
        .unwrap()
        .unwrap();
    fail_world(world, Format::Anvil, "already open");

    // Latched world (DisabledDimension kept alive after dropping live backend)
    backend.fail_read("region", TARGET.0, TARGET.1, &"injected read error");
    let disabled = open(world, &nether_dir, LevelShape::NETHER)
        .unwrap()
        .unwrap();
    assert!(disabled.storage_failure().is_some());
    drop(backend);
    fail_world(world, Format::Anvil, "latched");
    drop(disabled);

    // Conflicting world journal
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    fs::write(world.join(save::CONVERT_JOURNAL), b"native\n").unwrap();
    fail_world(world, Format::Anvil, "unfinished conversion to native");
    fs::write(world.join(save::CONVERT_JOURNAL), b"bogus\n").unwrap();
    fail_world(world, Format::Native, "unreadable");

    // Non-world directory refused without creating session.lock
    let empty = tempfile::tempdir().unwrap();
    fail_world(empty.path(), Format::Native, "not a world directory");
    assert!(!empty.path().join("session.lock").exists());

    // Existing metadata backup refused without overwriting it
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    fs::write(world.join(LEVEL_ANVIL_BACKUP), b"keep me").unwrap();
    fail_world(world, Format::Native, "already exists");
    assert_eq!(
        fs::read(world.join(LEVEL_ANVIL_BACKUP)).unwrap(),
        b"keep me"
    );
}

#[test]
#[cfg(unix)]
fn convert_world_refuses_symlinks_in_world() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let world = dir.path().join("world");
    let external = dir.path().join("external");
    fs::create_dir(&world).unwrap();
    fs::create_dir(&external).unwrap();
    fixture_world(&world);

    symlink(&external, world.join("dimensions/linked")).unwrap();
    fail_world(&world, Format::Native, "symlink");
    fs::remove_file(world.join("dimensions/linked")).unwrap();

    let real_level = dir.path().join("real-level.dat");
    fs::rename(world.join("level.dat"), &real_level).unwrap();
    symlink(&real_level, world.join("level.dat")).unwrap();
    fail_world(&world, Format::Native, "not a regular file");
}

fn any_dimension_is_native_or_switching(world: &Path) -> bool {
    DIMS.iter().any(|(id, _)| {
        let dir = save::dimension_dir(world, id);
        dir.join(STORE_DIR).exists()
            || dir.join(".chunk-convert-to-native").exists()
            || dir.join(".chunk-convert-to-anvil").exists()
    })
}

#[cfg(unix)]
fn assert_vanilla_and_horizon_crash_invariants(
    world: &Path,
    into: Format,
    original_level_bytes: &[u8],
    label: &str,
) {
    let any_native = any_dimension_is_native_or_switching(world);
    let level_tag = save::read_dat(&world.join("level.dat")).expect("level.dat must be readable");
    let is_guard = save::is_native_guard(&level_tag);

    // (a) Vanilla and older Horizon MUST refuse whenever any dimension is native or mid-switch.
    if any_native {
        assert!(
            is_guard,
            "{label}: native dimension present without guard level.dat"
        );
        assert!(
            !world.join("level.dat_old").exists(),
            "{label}: level.dat_old present alongside native storage"
        );
        let data = level_tag.get("Data").unwrap();
        // Vanilla rejects Data.version != 19132/19133.
        assert_eq!(data.get("version"), Some(&Tag::Int(0)), "{label}");
        // Older Horizon (pre-step-2) rejects Version.Series != "main".
        assert_eq!(
            data.get("Version")
                .and_then(|v| save::text(v.get("Series")))
                .as_deref(),
            Some("horizon:native"),
            "{label}"
        );
    } else if !is_guard {
        // Otherwise vanilla sees an intact Anvil world with the real metadata.
        assert_eq!(
            fs::read(world.join("level.dat")).unwrap(),
            original_level_bytes,
            "{label}: non-guard level.dat differs from original Anvil metadata"
        );
    } else {
        assert!(
            !world.join("level.dat_old").exists(),
            "{label}: level.dat_old must not coexist with guard"
        );
    }

    // (b) While the journal exists, this Horizon MUST refuse to open or mutate the world.
    if world.join(save::CONVERT_JOURNAL).exists() {
        assert!(
            save::require_no_conversion_journal(world).is_err(),
            "{label}: require_no_conversion_journal allowed open"
        );
        assert!(
            save::dedicated_world_needs_creation(world).is_err(),
            "{label}: dedicated_world_needs_creation allowed open"
        );
        assert!(
            save::level_data_needs_recovery(world).is_some(),
            "{label}: level_data_needs_recovery allowed open"
        );
        assert!(
            !save::fall_back_to_level_dat_old(world),
            "{label}: fall_back_to_level_dat_old mutated world"
        );
        assert!(
            save::write_level_dat(world, level_tag.clone()).is_err(),
            "{label}: write_level_dat allowed write"
        );
        assert!(
            save::prepare_world_storage(world, &mut save::Level::default(), true, true).is_err(),
            "{label}: prepare_world_storage allowed write"
        );
        assert!(
            save::SaveDir::for_world(world, "minecraft:overworld", LevelShape::OVERWORLD).is_err(),
            "{label}: SaveDir::for_world allowed open"
        );
        assert!(
            factory()(
                world,
                &save::dimension_dir(world, "minecraft:overworld"),
                LevelShape::OVERWORLD
            )
            .is_err(),
            "{label}: factory allowed open"
        );
        let opposite = match into {
            Format::Native => Format::Anvil,
            Format::Anvil => Format::Native,
        };
        fail_world(world, opposite, "unfinished conversion");
    }
}

#[test]
fn world_crash_child() {
    let Some(world) = std::env::var_os("HORIZON_WORLD_CRASH_ROOT").map(PathBuf::from) else {
        return;
    };
    let into = match std::env::var("HORIZON_WORLD_CRASH_INTO").unwrap().as_str() {
        "Native" => Format::Native,
        "Anvil" => Format::Anvil,
        _ => unreachable!(),
    };
    let crash_kind = std::env::var("HORIZON_WORLD_CRASH_KIND").unwrap();
    let crash_at: usize = std::env::var("HORIZON_WORLD_CRASH_AT")
        .unwrap()
        .parse()
        .unwrap();
    let (ctx, _) = world_context();
    let mut world_steps = 0usize;
    let mut dim_steps = 0usize;
    convert::convert_world_inner(
        &world,
        into,
        &ctx,
        Options::default(),
        |_| {},
        || {
            world_steps += 1;
            if crash_kind == "world" && world_steps == crash_at {
                std::process::abort();
            }
        },
        || {
            dim_steps += 1;
            if crash_kind == "dim" && dim_steps == crash_at {
                std::process::abort();
            }
        },
    )
    .unwrap();
    // Report the total step count via stdout so the parent knows the exact boundary count.
    println!("STEPS world={world_steps} dim={dim_steps}");
}

#[test]
#[ignore = "daily"]
#[cfg(unix)]
fn process_abort_at_every_world_and_dimension_boundary_recovers_both_ways() {
    use std::{os::unix::process::ExitStatusExt, process::Command};

    install_once();
    for into in [Format::Native, Format::Anvil] {
        // First measure the exact number of world and dimension switch boundaries.
        let measure_dir = tempfile::tempdir().unwrap();
        let measure_world = measure_dir.path();
        fixture_world(measure_world);
        if into == Format::Anvil {
            run_world(measure_world, Format::Native);
        }
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "tests::world_conversion::world_crash_child",
                "--nocapture",
            ])
            .env("HORIZON_WORLD_CRASH_ROOT", measure_world)
            .env("HORIZON_WORLD_CRASH_INTO", format!("{into:?}"))
            .env("HORIZON_WORLD_CRASH_KIND", "none")
            .env("HORIZON_WORLD_CRASH_AT", "0")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "measure {into:?}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout
            .lines()
            .find_map(|line| line.split_once("STEPS ").map(|(_, steps)| steps))
            .expect("STEPS line");
        let mut parts = line.split_whitespace();
        let total_world: usize = parts
            .next()
            .unwrap()
            .strip_prefix("world=")
            .unwrap()
            .parse()
            .unwrap();
        let total_dim: usize = parts
            .next()
            .unwrap()
            .strip_prefix("dim=")
            .unwrap()
            .parse()
            .unwrap();
        assert!(total_world >= 7, "{into:?}: {total_world}");
        assert!(total_dim >= 30, "{into:?}: {total_dim}");

        // Inject a process abort at EVERY world boundary and EVERY dimension switch boundary.
        let mut cases: Vec<(&str, usize)> = (1..=total_world).map(|s| ("world", s)).collect();
        cases.extend((1..=total_dim).map(|s| ("dim", s)));

        for (kind, crash_at) in cases {
            let dir = tempfile::tempdir().unwrap();
            let world = dir.path();
            let (original_level_bytes, expected) = fixture_world(world);
            if into == Format::Anvil {
                run_world(world, Format::Native);
            }
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "tests::world_conversion::world_crash_child",
                ])
                .env("HORIZON_WORLD_CRASH_ROOT", world)
                .env("HORIZON_WORLD_CRASH_INTO", format!("{into:?}"))
                .env("HORIZON_WORLD_CRASH_KIND", kind)
                .env("HORIZON_WORLD_CRASH_AT", crash_at.to_string())
                .output()
                .unwrap();
            let label = format!("{into:?} {kind} step {crash_at}");
            assert_eq!(
                output.status.signal(),
                Some(6),
                "{label}: {}",
                String::from_utf8_lossy(&output.stdout)
            );

            assert_vanilla_and_horizon_crash_invariants(world, into, &original_level_bytes, &label);

            // (c) Re-running the same conversion finishes cleanly unless the crash occurred right
            // after the journal was already removed (final sync step).
            if world.join(save::CONVERT_JOURNAL).exists() {
                run_world(world, into);
            } else {
                // Only the final two steps (right after journal unlink and after final dir sync)
                // can lack the journal.
                assert_eq!(kind, "world", "{label}");
                assert!(crash_at >= total_world - 1, "{label}");
                fail_world(
                    world,
                    into,
                    match into {
                        Format::Native => "already in native format",
                        Format::Anvil => "already in Anvil format",
                    },
                );
            }

            assert!(!world.join(save::CONVERT_JOURNAL).exists(), "{label}");
            assert!(
                save::dedicated_world_needs_creation(world)
                    .map(|needs| !needs)
                    .unwrap_or(false),
                "{label}: dedicated startup must accept finished world"
            );
            assert!(
                save::level_data_needs_recovery(world).is_none(),
                "{label}: level_data_needs_recovery must accept finished world"
            );
            match into {
                Format::Native => {
                    assert!(save::is_native_world(world), "{label}");
                    assert!(save::validate_native_guard(world).is_ok(), "{label}");
                    assert_eq!(
                        fs::read(world.join(save::NATIVE_LEVEL)).unwrap(),
                        original_level_bytes,
                        "{label}"
                    );
                    verify_native_records(world, &expected);
                }
                Format::Anvil => {
                    assert!(!save::is_native_world(world), "{label}");
                    assert!(!world.join(save::NATIVE_LEVEL).exists(), "{label}");
                    assert_eq!(
                        fs::read(world.join("level.dat")).unwrap(),
                        original_level_bytes,
                        "{label}"
                    );
                    verify_anvil_records(world, &expected);
                }
            }
        }
    }
}

#[test]
fn legacy_end_gateway_staging_errors_keep_the_anvil_world_usable() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    save::Level::default().write(world).unwrap();
    let level = fs::read(world.join("level.dat")).unwrap();
    let end = save::dimension_dir(world, "minecraft:the_end");
    let [full, ..] = fixture_dimension(&end, LevelShape::END, 40);
    let path = end.join("horizon-end-gateways.json");
    fs::write(&path, b"[").unwrap();
    fail_world(world, Format::Native, "horizon-end-gateways.json");
    assert_eq!(fs::read(&path).unwrap(), b"[");
    assert_eq!(read(&end, FULL_FILE, TARGET), full);
    assert_eq!(fs::read(world.join("level.dat")).unwrap(), level);
    assert!(!world.join(save::CONVERT_JOURNAL).exists());
    assert!(!end.join(STORE_DIR).exists());
    assert!(!end.join("chunks.anvil.backup").exists());
    fs::write(path, b"[]").unwrap();
    assert_eq!(run_world(world, Format::Native).verified(), 4);
}

#[test]
fn legacy_end_gateway_file_appearing_during_verification_stops_conversion() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    save::Level::default().write(world).unwrap();
    let end = save::dimension_dir(world, "minecraft:the_end");
    let [full, ..] = fixture_dimension(&end, LevelShape::END, 40);
    let path = end.join("horizon-end-gateways.json");
    let exits = b"[[[1,75,1],[100,80,100],true]]";
    let (context, _) = world_context();
    let result = convert_world(world, Format::Native, &context, Options::default(), |p| {
        if p.progress.phase == Phase::Verify && p.progress.done == p.progress.total {
            fs::write(&path, exits).unwrap();
        }
    });
    let error = result.unwrap_err().to_string();
    assert!(error.contains("gateway exits changed"), "{error}");
    assert_eq!(fs::read(path).unwrap(), exits);
    assert_eq!(read(&end, FULL_FILE, TARGET), full);
    assert!(!world.join(save::CONVERT_JOURNAL).exists());
    assert!(!end.join(STORE_DIR).exists());
}

#[test]
fn legacy_end_gateway_archive_resumes_after_the_side_file_moves() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    save::Level::default().write(world).unwrap();
    let end = save::dimension_dir(world, "minecraft:the_end");
    fs::create_dir_all(end.join("region")).unwrap();
    let file = "horizon-end-gateways.json";
    let backup = end.join("chunks.anvil.backup").join(file);
    fs::write(end.join(file), b"[]").unwrap();
    let elsewhere = save::dimension_dir(world, "minecraft:overworld");
    fs::create_dir_all(elsewhere.join("region")).unwrap();
    fs::write(elsewhere.join(file), b"unrelated").unwrap();
    let (context, _) = world_context();
    let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = convert::convert_world_inner(
            world,
            Format::Native,
            &context,
            Options::default(),
            |_| {},
            || {},
            || {
                if backup.is_file() {
                    panic!("simulated stop after archiving the old gateway file");
                }
            },
        );
    }));
    assert!(interrupted.is_err());
    assert!(backup.is_file() && world.join(save::CONVERT_JOURNAL).exists());
    run_world(world, Format::Native);
    assert!(save::is_native_world(world));
    assert!(!world.join(save::CONVERT_JOURNAL).exists());
    assert_eq!(fs::read(backup).unwrap(), b"[]");
    assert!(!end.join(file).exists());
    assert_eq!(fs::read(elsewhere.join(file)).unwrap(), b"unrelated");
}

#[test]
fn invalid_later_dimension_does_not_publish_world_conversion() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let (level, expected) = fixture_world(world);
    let last = save::dimension_dir(world, DIMS[2].0);
    let mut invalid = expected[2].2[1].clone();
    if let Tag::Compound(fields) = &mut invalid.tag {
        fields.insert("xPos".into(), Tag::Int(PROTO.0 + 1));
    } else {
        panic!("expected a compound proto");
    }
    fs::remove_file(last.join(PROTO_FILE)).unwrap();
    write(&last, PROTO_FILE, PROTO, &invalid);
    fail_world(world, Format::Native, "coordinate");
    assert_eq!(fs::read(world.join("level.dat")).unwrap(), level);
    assert!(!world.join(save::CONVERT_JOURNAL).exists());
    assert!(!world.join(save::NATIVE_LEVEL).exists());
    assert!(!world.join(STORE_DIR).exists());
    assert!(!world.join(LEVEL_ANVIL_BACKUP).exists());
    for (id, _) in DIMS {
        let dimension = save::dimension_dir(world, id);
        assert!(dimension.join("region").is_dir(), "{id}");
        assert!(dimension.join(FULL_FILE).is_file(), "{id}");
        for entry in [
            STORE_DIR,
            "chunks.anvil.backup",
            ".chunk-convert-to-native",
            ".chunk-convert-to-anvil",
        ] {
            assert!(!dimension.join(entry).exists(), "{id}: {entry}");
        }
    }
}

#[test]
fn converts_clean_carrier_world_round_trip() {
    use horizon_client_lib::carrier_store::{OpKind, Opened, Store, in_use_flag};
    use horizon_world::carrier::{
        codec as carrier_codec,
        contact::RigidTransform,
        model::{Carrier, Cell, LocalPos},
    };

    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    fs::create_dir_all(world.join("data")).unwrap();
    let carrier = Carrier::new(
        42,
        1,
        0,
        RigidTransform::identity_at(horizon_core::geometry::Vec3::new(0.0, 0.0, 0.0)).unwrap(),
        vec![Cell::new(LocalPos::new(0, 0, 0), "minecraft:stone", Vec::new(), None).unwrap()],
    )
    .unwrap();
    let payload = carrier_codec::encode(&carrier).unwrap();
    let mut carriers = Store::first_use(world, true).unwrap();
    carriers.write_carrier(42, 1, &payload).unwrap();
    carriers
        .begin(OpKind::Assemble, 42, 1, "minecraft:overworld")
        .unwrap();
    carriers.commit().unwrap();
    assert!(carriers.journal().in_progress.is_none());
    drop(carriers);

    // A missing listed carrier payload must be refused on Anvil -> Native before journal.
    let carrier_path = {
        let Opened::Live(store) = Store::open(world).unwrap() else {
            panic!("expected live carrier store");
        };
        store.carrier_path(42, 1)
    };
    fs::remove_file(&carrier_path).unwrap();
    fail_world(world, Format::Native, "does not read");
    assert!(!world.join(save::CONVERT_JOURNAL).exists());
    fs::write(&carrier_path, &payload).unwrap();

    // Anvil -> Native succeeds for a clean carrier world and preserves flag + live carrier.
    run_world(world, Format::Native);
    assert!(save::is_native_world(world));
    assert!(in_use_flag(world));
    let Opened::Live(native_store) = Store::open(world).unwrap() else {
        panic!("expected live carrier store after Anvil -> Native");
    };
    assert!(native_store.journal().lists(42, 1));
    drop(native_store);

    // A corrupt listed carrier payload must be refused on Native -> Anvil before staging/journal.
    fs::write(&carrier_path, b"corrupt-carrier").unwrap();
    fail_world(world, Format::Anvil, "does not decode");
    assert!(!world.join(save::CONVERT_JOURNAL).exists());
    fs::write(&carrier_path, &payload).unwrap();

    // Native -> Anvil succeeds once the carrier payload is valid and preserves flag + live carrier.
    run_world(world, Format::Anvil);
    assert!(!save::is_native_world(world));
    assert!(in_use_flag(world));
    let Opened::Live(anvil_store) = Store::open(world).unwrap() else {
        panic!("expected live carrier store after Native -> Anvil");
    };
    assert!(anvil_store.journal().lists(42, 1));
}

#[test]
fn refuses_converting_world_with_in_progress_carrier_operation() {
    use horizon_client_lib::carrier_store::{OpKind, Store};
    use horizon_world::carrier::{
        codec as carrier_codec,
        contact::RigidTransform,
        model::{Carrier, Cell, LocalPos},
    };

    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    fs::create_dir_all(world.join("data")).unwrap();
    let carrier = Carrier::new(
        55,
        1,
        0,
        RigidTransform::identity_at(horizon_core::geometry::Vec3::new(0.0, 0.0, 0.0)).unwrap(),
        vec![Cell::new(LocalPos::new(0, 0, 0), "minecraft:stone", Vec::new(), None).unwrap()],
    )
    .unwrap();
    let mut carriers = Store::first_use(world, true).unwrap();
    carriers
        .write_carrier(55, 1, &carrier_codec::encode(&carrier).unwrap())
        .unwrap();
    carriers
        .begin(OpKind::Assemble, 55, 1, "minecraft:overworld")
        .unwrap();
    drop(carriers);

    fail_world(world, Format::Native, "unfinished carrier transfer");
    assert!(!world.join(save::CONVERT_JOURNAL).exists());

    // Commit the operation, convert to Native, then start a new in-progress op and check Native -> Anvil.
    let horizon_client_lib::carrier_store::Opened::Live(mut carriers) = Store::open(world).unwrap()
    else {
        panic!("expected live carrier store");
    };
    carriers.commit().unwrap();
    drop(carriers);
    run_world(world, Format::Native);

    let horizon_client_lib::carrier_store::Opened::Live(mut carriers) = Store::open(world).unwrap()
    else {
        panic!("expected live native carrier store");
    };
    carriers
        .begin(OpKind::Disassemble, 55, 1, "minecraft:overworld")
        .unwrap();
    drop(carriers);
    fail_world(world, Format::Anvil, "unfinished carrier transfer");
    assert!(!world.join(save::CONVERT_JOURNAL).exists());
}

#[test]
fn convert_world_resume_to_native_preserves_newer_anvil_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let (original, _) = fixture_world(world);
    let (context, _) = world_context();
    let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = convert::convert_world_inner(
            world,
            Format::Native,
            &context,
            Options::default(),
            |_| {},
            || {
                if world.join(save::NATIVE_LEVEL).exists() {
                    panic!("simulated crash before replacing level.dat with the guard");
                }
            },
            || {},
        );
    }));
    assert!(interrupted.is_err());
    let mut root = save::read_dat(&world.join("level.dat")).unwrap();
    let Some(Tag::Compound(data)) = root.get_mut("Data") else {
        panic!("missing Data compound");
    };
    data.insert("Time".into(), Tag::Long(99_999));
    save::write_dat_durable(&world.join("level.dat"), root).unwrap();
    let newer = fs::read(world.join("level.dat")).unwrap();
    run_world(world, Format::Native);
    assert_eq!(fs::read(world.join(save::NATIVE_LEVEL)).unwrap(), newer);
    assert_eq!(fs::read(world.join(LEVEL_ANVIL_BACKUP)).unwrap(), original);
}

#[test]
fn converts_nested_dimension_named_data() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    let nested = save::dimension_dir(world, "test:foo/data");
    fixture_dimension(&nested, LevelShape::OVERWORLD, 99);
    let report = run_world(world, Format::Native);
    assert!(
        report
            .dimensions
            .iter()
            .any(|dim| dim.id == "test:foo/data"),
        "expected test:foo/data in {:?}",
        report.dimensions
    );
    assert!(nested.join(STORE_DIR).is_dir());
    let report = run_world(world, Format::Anvil);
    assert!(
        report
            .dimensions
            .iter()
            .any(|dim| dim.id == "test:foo/data"),
        "expected test:foo/data in {:?}",
        report.dimensions
    );
    assert!(!nested.join(STORE_DIR).exists());
    assert!(nested.join(FULL_FILE).is_file());
}

/// Interrupt Native -> Anvil right after restoring level.dat, before removing level.horizon.dat.
fn interrupt_anvil_conversion_after_level_dat_restore(world: &Path) {
    let (ctx, _) = world_context();
    let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = convert::convert_world_inner(
            world,
            Format::Anvil,
            &ctx,
            Options::default(),
            |_| {},
            || {
                let restored = save::read_dat(&world.join("level.dat"))
                    .as_ref()
                    .is_some_and(|root| !save::is_native_guard(root));
                if restored && world.join(save::NATIVE_LEVEL).exists() {
                    panic!(
                        "simulated crash between level.dat restore and level.horizon.dat unlink"
                    );
                }
            },
            || {},
        );
    }));
    assert!(
        interrupted.is_err(),
        "expected interruption after level.dat restore"
    );
    assert!(world.join(save::CONVERT_JOURNAL).is_file());
}

#[test]
fn convert_world_resume_to_anvil_preserves_newer_level_dat_saved_before_cleanup() {
    install_once();
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let (_, expected) = fixture_world(world);
    run_world(world, Format::Native);

    interrupt_anvil_conversion_after_level_dat_restore(world);
    assert!(world.join(save::NATIVE_LEVEL).is_file());
    assert!(!any_dimension_is_native_or_switching(world));

    // Vanilla or older Horizon can now open and save the Anvil world, writing a newer level.dat
    // while the stale level.horizon.dat and .chunk-convert-world are still present.
    let mut root = save::read_dat(&world.join("level.dat")).unwrap();
    let Some(Tag::Compound(data)) = root.get_mut("Data") else {
        panic!("missing Data compound");
    };
    data.insert("LevelName".into(), Tag::String("Saved by vanilla".into()));
    data.insert("Time".into(), Tag::Long(99_999));
    save::write_dat_durable(&world.join("level.dat"), root).unwrap();
    let newer_level_bytes = fs::read(world.join("level.dat")).unwrap();
    assert_ne!(
        newer_level_bytes,
        fs::read(world.join(save::NATIVE_LEVEL)).unwrap()
    );

    // Resuming the conversion finishes cleanup without overwriting the newer level.dat.
    let resumed = run_world(world, Format::Anvil);
    assert!(
        resumed
            .dimensions
            .iter()
            .all(|d| d.outcome == DimensionOutcome::AlreadyConverted)
    );
    assert!(!world.join(save::CONVERT_JOURNAL).exists());
    assert!(!world.join(save::NATIVE_LEVEL).exists());
    assert_eq!(
        fs::read(world.join("level.dat")).unwrap(),
        newer_level_bytes
    );
    let level = save::Level::read(world).unwrap();
    assert_eq!(level.name, "Saved by vanilla");
    assert_eq!(level.time, 99_999);
    verify_anvil_records(world, &expected);
}

#[test]
fn convert_world_resume_to_anvil_keeps_newer_metadata_left_only_in_level_dat_old() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let (_, expected) = fixture_world(world);
    run_world(world, Format::Native);
    interrupt_anvil_conversion_after_level_dat_restore(world);

    // A writer saves newer metadata, then stops after its next save rotated that file to
    // level.dat_old and before the replacement was installed.
    let mut root = save::read_dat(&world.join("level.dat")).unwrap();
    let Some(Tag::Compound(data)) = root.get_mut("Data") else {
        panic!("missing Data compound");
    };
    data.insert("Time".into(), Tag::Long(99_999));
    save::write_dat_durable(&world.join("level.dat"), root).unwrap();
    let newer = fs::read(world.join("level.dat")).unwrap();
    fs::rename(world.join("level.dat"), world.join("level.dat_old")).unwrap();

    run_world(world, Format::Anvil);
    assert!(!world.join(save::CONVERT_JOURNAL).exists());
    assert!(!world.join(save::NATIVE_LEVEL).exists());
    assert_eq!(fs::read(world.join("level.dat")).unwrap(), newer);
    verify_anvil_records(world, &expected);
}

#[test]
fn converts_a_dimension_named_like_a_native_store() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    let id = "test:a/chunks.horizon";
    let nested = save::dimension_dir(world, id);
    fixture_dimension(&nested, LevelShape::OVERWORLD, 77);
    let report = run_world(world, Format::Native);
    assert!(
        report.dimensions.iter().any(|dim| dim.id == id),
        "expected {id} in {:?}",
        report.dimensions
    );
    assert!(nested.join(STORE_DIR).is_dir());
    let report = run_world(world, Format::Anvil);
    assert!(
        report.dimensions.iter().any(|dim| dim.id == id),
        "expected {id} in {:?}",
        report.dimensions
    );
    assert!(!nested.join(STORE_DIR).exists());
    assert!(nested.join(FULL_FILE).is_file());
}

#[test]
fn converts_a_dimension_named_like_a_converter_artifact() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    let id = "test:foo/.chunk-convert-pocket";
    let pocket = save::dimension_dir(world, id);
    fixture_dimension(&pocket, LevelShape::OVERWORLD, 55);
    let report = run_world(world, Format::Native);
    assert!(
        report.dimensions.iter().any(|dim| dim.id == id),
        "expected {id} in {:?}",
        report.dimensions
    );
    assert!(pocket.join(STORE_DIR).is_dir());
}

#[test]
fn refuses_a_valid_dimension_name_that_could_be_old_staging() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    let nested = save::dimension_dir(world, "test:foo/.chunk-convert-staging-pocket");
    fixture_dimension(&nested, LevelShape::OVERWORLD, 55);
    fail_world(world, Format::Native, "could be a dimension");
    assert!(nested.join(FULL_FILE).is_file());
    assert!(!world.join(save::CONVERT_JOURNAL).exists());
    assert!(!world.join(save::NATIVE_LEVEL).exists());
}

#[test]
fn refuses_a_backup_named_folder_that_holds_a_dimension_store() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    run_world(world, Format::Native);
    // `mod:realm/deep/chunks.anvil.backup` is a valid level id: in a native world its store
    // sits inside the folder the conversion left as `mod:realm/deep`'s Anvil backup.
    let backup = save::dimension_dir(world, DIMS[2].0).join("chunks.anvil.backup");
    assert!(backup.join("region").is_dir());
    let store = backup.join(STORE_DIR);
    fs::create_dir(&store).unwrap();
    fs::write(store.join("commit.sec"), b"store").unwrap();
    fail_world(world, Format::Anvil, "named like a conversion backup");
    assert!(world.join(save::NATIVE_LEVEL).is_file());
    assert!(!world.join(save::CONVERT_JOURNAL).exists());
    assert!(store.join("commit.sec").is_file());
}

#[test]
fn refuses_nested_dimensions_inside_a_backups_storage_folders() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    fixture_world(world);
    run_world(world, Format::Native);
    let backup = save::dimension_dir(world, DIMS[2].0).join("chunks.anvil.backup");
    // Both the backup name and its storage folder can be segments of a level ID.
    for folder in ["region", "entities", "poi"] {
        let store = backup.join(folder).join(STORE_DIR);
        fs::create_dir(&store).unwrap();
        let marker = store.join("commit.sec");
        fs::write(&marker, b"store").unwrap();
        fail_world(world, Format::Anvil, "nested directory");
        assert!(world.join(save::NATIVE_LEVEL).is_file());
        assert!(!world.join(save::CONVERT_JOURNAL).exists());
        assert_eq!(fs::read(&marker).unwrap(), b"store");
        fs::remove_file(marker).unwrap();
        fs::remove_dir(store).unwrap();
    }
    run_world(world, Format::Anvil);
}

#[test]
fn nested_anvil_storage_is_refused_before_it_can_be_hidden_in_a_backup() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let (level, _) = fixture_world(world);
    let dim = save::dimension_dir(world, DIMS[2].0);
    for parent in [
        dim.join("region"),
        dim.join("chunks.horizon.backup").join(STORE_DIR),
    ] {
        let nested = parent.join("region");
        fs::create_dir_all(&nested).unwrap();
        fail_world(world, Format::Native, "nested directory");
        assert_eq!(fs::read(world.join("level.dat")).unwrap(), level);
        assert!(!world.join(save::CONVERT_JOURNAL).exists());
        assert!(!world.join(save::NATIVE_LEVEL).exists());
        fs::remove_dir(nested).unwrap();
    }
}

#[test]
fn keep_staging_retains_every_unpublished_dimension_when_a_later_one_fails() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let (_, expected) = fixture_world(world);
    let last = save::dimension_dir(world, DIMS[2].0);
    let mut invalid = expected[2].2[1].clone();
    if let Tag::Compound(fields) = &mut invalid.tag {
        fields.insert("xPos".into(), Tag::Int(PROTO.0 + 1));
    } else {
        panic!("expected a compound proto");
    }
    fs::remove_file(last.join(PROTO_FILE)).unwrap();
    write(&last, PROTO_FILE, PROTO, &invalid);
    let (ctx, _) = world_context();
    let options = Options { keep_staging: true };
    let error = convert_world(world, Format::Native, &ctx, options, |_| {})
        .unwrap_err()
        .to_string();
    assert!(error.contains("coordinate"), "{error}");
    for (id, _) in DIMS {
        let kept = fs::read_dir(save::dimension_dir(world, id))
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".chunk-convert-staging-")
            })
            .count();
        assert_eq!(kept, 1, "{id}: {error}");
    }
    assert!(!world.join(save::CONVERT_JOURNAL).exists());
}

#[test]
fn anvil_world_converts_with_an_empty_folder_named_like_a_native_store() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let (_, expected) = fixture_world(world);
    let empty = save::dimension_dir(world, "test:a").join(STORE_DIR);
    fs::create_dir_all(&empty).unwrap();
    let report = run_world(world, Format::Native);
    assert!(
        report.dimensions.iter().all(|dim| dim.id != "test:a"),
        "{:?}",
        report.dimensions
    );
    verify_native_records(world, &expected);
}

#[test]
fn refuses_oversized_level_metadata_before_converting() {
    let oversized = Limits::saved().max_stored_bytes() as u64 + 1;

    // Anvil -> native: oversized level.dat is refused before touching the world.
    let anvil_dir = tempfile::tempdir().unwrap();
    let anvil_world = anvil_dir.path();
    fixture_world(anvil_world);
    fs::File::create(anvil_world.join("level.dat"))
        .unwrap()
        .set_len(oversized)
        .unwrap();
    fail_world(anvil_world, Format::Native, "file too large");
    assert!(!anvil_world.join(save::CONVERT_JOURNAL).exists());
    assert!(!anvil_world.join(save::NATIVE_LEVEL).exists());

    // Native -> Anvil: oversized level.horizon.dat is refused before touching the world.
    let native_dir = tempfile::tempdir().unwrap();
    let native_world = native_dir.path();
    fixture_world(native_world);
    run_world(native_world, Format::Native);
    fs::File::create(native_world.join(save::NATIVE_LEVEL))
        .unwrap()
        .set_len(oversized)
        .unwrap();
    fail_world(native_world, Format::Anvil, "file too large");
    assert!(!native_world.join(save::CONVERT_JOURNAL).exists());
}
