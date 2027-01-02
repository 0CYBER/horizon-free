use super::{SHAPE, TARGET, change, chunk, context, part, proto};
use crate::convert::{self, Format, Options, Outcome, Phase, Progress, convert_dimension};
use crate::{NativeBackend, STORE_DIR, factory};
use horizon_chunk_store::vfs::{RealVfs, SyncMode};
use horizon_client_lib::{
    assets::{Assets, Properties},
    biome::Biomes,
    chunk::Chunk,
    containers::BlockEntity,
    save::{self, Backend, BackendContext, BackendRecord, SaveTables, SessionLock},
};
use horizon_core::{
    nbt::{Limits, NamedTag, Tag},
    position::{BlockPos, ChunkPos},
    ticks::{SavedTick, TickPriority, TickTypeId},
    version::DATA_VERSION,
};
use horizon_world::{
    compression::Compression,
    fluid::{ModFluidRules, ModFluidType, register_mod_fluid},
    region::{ChunkRecord, RegionFile, RegionWriter},
    registry::{BlockRegistry, BlockStateId},
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

pub(super) const FULL_FILE: &str = "region/r.-1.0.mca";
pub(super) const PROTO_FILE: &str = "region/r.0.0.mca";
pub(super) const ENTITY_FILE: &str = "entities/r.1.0.mca";
pub(super) const POI_FILE: &str = "poi/r.-2.0.mca";
const EMPTY_FILE: &str = "region/r.10.10.mca";
pub(super) const PROTO: (i32, i32) = (4, 4);
pub(super) const ENTITY: (i32, i32) = (33, 4);
pub(super) const POI: (i32, i32) = (-33, 4);

pub(super) fn tables() -> BackendContext<'static> {
    static TABLES: OnceLock<SaveTables> = OnceLock::new();
    let mut context = context();
    context.tables = Some(TABLES.get_or_init(|| save_tables(context.registry)));
    context
}

fn save_tables(registry: &'static BlockRegistry) -> SaveTables {
    SaveTables::new(&Assets {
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
    })
}

fn open_native_store(dir: &Path) -> std::io::Result<NativeBackend> {
    NativeBackend::open(
        Arc::new(RealVfs::new(SyncMode::Fsync)),
        dir,
        SHAPE,
        Arc::default(),
    )
}

pub(super) fn write(root: &Path, name: &str, pos: (i32, i32), tag: &NamedTag) {
    let mut writer = RegionWriter::create(root.join(name)).unwrap();
    writer
        .write(ChunkPos::new(pos.0, pos.1), &compressed(tag))
        .unwrap();
    writer.finish().unwrap();
}

fn compressed(tag: &NamedTag) -> ChunkRecord {
    ChunkRecord::from_nbt(tag, Compression::Zlib, 0, Limits::saved()).unwrap()
}

pub(super) fn read(root: &Path, name: &str, pos: (i32, i32)) -> NamedTag {
    read_at(root, name, pos).unwrap()
}

fn read_at(root: &Path, name: &str, pos: (i32, i32)) -> Option<NamedTag> {
    RegionFile::open(root.join(name))
        .unwrap()
        .read_nbt(ChunkPos::new(pos.0, pos.1))
        .unwrap()
}

pub(super) fn tag(fields: impl IntoIterator<Item = (&'static str, Tag)>) -> NamedTag {
    NamedTag {
        name: "".into(),
        tag: Tag::compound(fields),
    }
}

fn fixture(root: &Path) -> [NamedTag; 4] {
    let context = tables();
    let mut full = chunk(TARGET, 1);
    let y = full.min_y();
    let pos = (TARGET.0 * 16, y, TARGET.1 * 16);
    full.set(0, y, 0, 2);
    full.set_revised_block_entities(vec![(pos, BlockEntity::Chest(vec![None; 27]))], [None]);
    let extras = Arc::make_mut(full.saved.get_or_insert_default());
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
    let mut full = save::encode_with(
        &full,
        context.registry,
        context.biomes,
        context.tables,
        SHAPE,
    );
    let Some(Tag::List(entities)) = full.tag.get_mut("block_entities") else {
        panic!("expected block entities");
    };
    let Tag::Compound(fields) = &mut entities[0] else {
        panic!("expected block entity compound");
    };
    fields.insert(
        "horizon:attachments".into(),
        Tag::compound([("test", Tag::compound([("marker", Tag::Int(7))]))]),
    );
    let proto = proto(chunk(PROTO, 2));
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
    for (file, pos, tag) in [
        (FULL_FILE, TARGET, &full),
        (PROTO_FILE, PROTO, &proto),
        (ENTITY_FILE, ENTITY, &entity),
        (POI_FILE, POI, &poi),
    ] {
        write(root, file, pos, tag);
    }
    fs::File::create(root.join(EMPTY_FILE)).unwrap();
    [full, proto, entity, poi]
}

fn run(root: &Path, into: Format) -> Outcome {
    convert_dimension(root, into, &tables(), Options::default(), |_| {}).unwrap()
}

#[test]
fn round_trip_preserves_full_proto_entities_and_poi() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let [full, proto, entity, poi] = fixture(root);
    for field in ["block_entities", "block_ticks", "fluid_ticks"] {
        assert!(
            matches!(full.tag.get(field), Some(Tag::List(items)) if !items.is_empty()),
            "missing fixture {field}"
        );
    }
    assert!(full.tag.get("Heightmaps").is_some());
    let mut progress = Vec::new();
    let outcome = convert_dimension(
        root,
        Format::Native,
        &tables(),
        Options::default(),
        |entry| progress.push(entry),
    )
    .unwrap();
    let Outcome::Converted(report) = outcome else {
        panic!("conversion did not run")
    };
    assert_eq!(
        (
            report.native_chunks,
            report.nbt_chunks,
            report.entities,
            report.poi
        ),
        (1, 1, 1, 1)
    );
    assert!(report.bytes_before > 0 && report.bytes_after > 0);
    assert_eq!(
        progress.first(),
        Some(&Progress {
            phase: Phase::Write,
            done: 0,
            total: 4
        })
    );
    assert_eq!(
        progress.last(),
        Some(&Progress {
            phase: Phase::Verify,
            done: 4,
            total: 4
        })
    );
    let recovered_from_native = run(root, Format::Anvil);
    let Outcome::Converted(reverse) = recovered_from_native else {
        panic!("reverse conversion did not run")
    };
    assert_eq!(
        (
            reverse.native_chunks,
            reverse.nbt_chunks,
            reverse.entities,
            reverse.poi
        ),
        (1, 1, 1, 1)
    );
    assert!(root.join("chunks.anvil.backup").join(EMPTY_FILE).is_file());
    assert!(root.join("chunks.horizon.backup").join(STORE_DIR).is_dir());
    assert_eq!(read(root, FULL_FILE, TARGET), full);
    assert_eq!(read(root, PROTO_FILE, PROTO), proto);
    assert_eq!(read(root, ENTITY_FILE, ENTITY), entity);
    assert_eq!(read(root, POI_FILE, POI), poi);
}

#[test]
fn native_export_writes_the_entity_chunk_and_passenger_in_java_order() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let entity = tag([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("Position", Tag::IntArray(vec![ENTITY.0, ENTITY.1])),
        (
            "Entities",
            Tag::List(vec![Tag::compound([
                ("id", Tag::String("minecraft:pig".into())),
                ("Rotation", Tag::List(vec![])),
            ])]),
        ),
    ]);
    let backend = open_native_store(&root.join(STORE_DIR)).unwrap();
    backend
        .write("entities", &[(ENTITY, BackendRecord::Tag(&entity))])
        .unwrap();
    drop(backend);
    run(root, Format::Anvil);

    let chunk = RegionFile::open(root.join(ENTITY_FILE))
        .unwrap()
        .read(ChunkPos::new(ENTITY.0, ENTITY.1))
        .unwrap()
        .unwrap();
    let bytes = chunk
        .compression
        .decode(&chunk.compressed, Limits::saved().max_bytes)
        .unwrap();
    let mut expected = b"\x0a\0\0\x0b\0\x08Position\0\0\0\x02".to_vec();
    expected.extend(ENTITY.0.to_be_bytes());
    expected.extend(ENTITY.1.to_be_bytes());
    expected.extend(b"\x03\0\x0bDataVersion");
    expected.extend(DATA_VERSION.to_be_bytes());
    expected.extend(
        b"\x09\0\x08Entities\x0a\0\0\0\x01\
        \x08\0\x02id\0\x0dminecraft:pig\
        \x09\0\x08Rotation\0\0\0\0\0\0\0",
    );
    assert_eq!(bytes, expected);
}

#[test]
fn empty_anvil_export_stays_anvil_even_with_native_default() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::create_dir(root.join("region")).unwrap();
    fs::File::create(root.join(EMPTY_FILE)).unwrap();
    run(root, Format::Native);
    let Outcome::Converted(report) = run(root, Format::Anvil) else {
        panic!("expected new conversion");
    };
    assert_eq!(report.verified(), 0);
    assert!(factory()(root, root, SHAPE).unwrap().is_none());
    assert!(root.join("chunks.anvil.backup").join(EMPTY_FILE).is_file());
}

#[test]
fn legacy_end_gateway_exits_survive_native_conversion_and_export() {
    use horizon_client_lib::{
        chunk::{LevelShape, LevelShapes},
        containers::EndGateway,
    };

    super::install_once();
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    save::Level::default().write(world).unwrap();
    let end = save::dimension_dir(world, "minecraft:the_end");
    static BLOCKS: OnceLock<BlockRegistry> = OnceLock::new();
    let registry = BLOCKS.get_or_init(|| {
        super::test_registry(
            br#"{"states":[
        ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
        ["minecraft:end_gateway",false,false,"",{"id":"minecraft:end_gateway"}]
    ],"defaults":{"minecraft:air":0,"minecraft:end_gateway":1}}"#,
        )
    });
    let context = convert::WorldContext {
        registry,
        biomes: tables().biomes,
        tables: &save_tables(registry),
        shapes: &LevelShapes::VANILLA,
    };
    let shape = LevelShape::END;
    let mut chunk = Chunk::with_layout(0, 0, shape.column());
    for x in 1..=3 {
        chunk.set(x, 75, 1, 1);
    }
    let entity = |exit_portal| {
        BlockEntity::EndGateway(EndGateway {
            age: 123,
            exit_portal,
            exact_teleport: false,
        })
    };
    chunk.set_revised_block_entities(
        vec![
            ((1, 75, 1), entity(None)),
            ((2, 75, 1), entity(Some([9, 80, 9]))),
        ],
        [None; 2],
    );
    let encode = |chunk: &Chunk| {
        save::encode_with(chunk, registry, context.biomes, Some(context.tables), shape)
    };
    let original = encode(&chunk);
    write(&end, PROTO_FILE, (0, 0), &original);
    // Duplicate keys take the last value. Existing exits win, a missing entity is
    // created for a gateway, and an entry at a removed gateway is stale.
    let map = br#"[
        [[1,75,1],[1,1,1],false], [[1,75,1],[100,80,100],true],
        [[2,75,1],[101,80,101],true], [[3,75,1],[102,80,102],false],
        [[4,75,1],[103,80,103],true]
    ]"#;
    let legacy = end.join("horizon-end-gateways.json");
    fs::write(&legacy, map).unwrap();
    let check = |record: &NamedTag| {
        let Some(Tag::List(entities)) = record.tag.get("block_entities") else {
            panic!("missing block entities");
        };
        let at = |x| {
            entities
                .iter()
                .find(|e| e.get("x") == Some(&Tag::Int(x)))
                .unwrap()
        };
        assert_eq!(
            at(1).get("exit_portal"),
            Some(&Tag::IntArray(vec![100, 80, 100]))
        );
        assert_eq!(at(1).get("ExactTeleport"), Some(&Tag::Byte(1)));
        assert_eq!(at(1).get("Age"), Some(&Tag::Long(123)));
        assert_eq!(
            at(2).get("exit_portal"),
            Some(&Tag::IntArray(vec![9, 80, 9]))
        );
        assert_eq!(at(2).get("ExactTeleport"), None);
        assert_eq!(
            at(3).get("exit_portal"),
            Some(&Tag::IntArray(vec![102, 80, 102]))
        );
        assert_eq!(entities.len(), 3);
    };
    let convert =
        |into| convert::convert_world(world, into, &context, Options::default(), |_| {}).unwrap();
    assert_eq!(convert(Format::Native).verified(), 1);
    {
        let backend = factory()(world, &end, shape).unwrap().unwrap();
        let ctx = BackendContext {
            registry,
            biomes: context.biomes,
            tables: Some(context.tables),
            shape,
        };
        let Some(save::BackendChunk::Chunk(chunk)) = backend.load_chunk(0, 0, &ctx).unwrap() else {
            panic!("expected a full native End chunk");
        };
        check(&encode(&chunk));
    }
    let backup = end.join("chunks.anvil.backup");
    assert_eq!(read(&backup, PROTO_FILE, (0, 0)), original);
    assert_eq!(
        fs::read(backup.join("horizon-end-gateways.json")).unwrap(),
        map
    );
    assert!(!legacy.exists());
    assert_eq!(convert(Format::Anvil).verified(), 1);
    check(&read(&end, PROTO_FILE, (0, 0)));
    assert!(!legacy.exists());
}

#[test]
fn upgrades_117_chunk_and_proto_with_the_saved_version() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    fs::File::create(world.join("level.dat")).unwrap();
    fs::File::create(world.join("session.lock")).unwrap();
    let dimension = world.join("dimensions/minecraft/overworld");
    let root = dimension.as_path();
    write(
        root,
        FULL_FILE,
        TARGET,
        &legacy_chunk(TARGET, "full", Some(vec![0; 256])),
    );
    write(
        root,
        PROTO_FILE,
        PROTO,
        &legacy_chunk(PROTO, "carvers", None),
    );
    failure(root, Format::Native, "requires world generator settings");
    save::write_world_gen_settings(world, 42, Default::default()).unwrap();
    let Outcome::Converted(report) = run(root, Format::Native) else {
        panic!("expected new conversion")
    };
    assert_eq!((report.native_chunks, report.nbt_chunks), (0, 2));
    run(root, Format::Anvil);
    for (file, pos) in [(FULL_FILE, TARGET), (PROTO_FILE, PROTO)] {
        let output = read(root, file, pos);
        assert_eq!(output.tag.get("DataVersion"), Some(&Tag::Int(DATA_VERSION)));
        assert!(output.tag.get("Level").is_none());
    }
    let full = save::decode_saved_full(&read(root, FULL_FILE, TARGET), &tables()).unwrap();
    assert_eq!(full.block(0, 0, 0), BlockStateId(1));
}

fn legacy_chunk(pos: (i32, i32), status: &str, words: Option<Vec<i64>>) -> NamedTag {
    let mut section = vec![
        ("Y", Tag::Byte(0)),
        (
            "Palette",
            Tag::List(vec![Tag::compound([(
                "Name",
                Tag::String("minecraft:stone".into()),
            )])]),
        ),
    ];
    if let Some(words) = words {
        section.push(("BlockStates", Tag::LongArray(words)));
    }
    tag([
        ("DataVersion", Tag::Int(2730)),
        (
            "Level",
            Tag::compound([
                ("xPos", Tag::Int(pos.0)),
                ("zPos", Tag::Int(pos.1)),
                ("Status", Tag::String(status.into())),
                (
                    "Structures",
                    Tag::compound([("Starts", Tag::Compound(Default::default()))]),
                ),
                (
                    "Sections",
                    Tag::List(if status == "full" {
                        vec![Tag::compound(section)]
                    } else {
                        Vec::new()
                    }),
                ),
            ]),
        ),
    ])
}

#[test]
fn rejects_invalid_legacy_block_data_before_the_fixer_can_replace_it() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, FULL_FILE, TARGET, &legacy_chunk(TARGET, "full", None));
    let before = fs::read(root.join(FULL_FILE)).unwrap();
    failure(root, Format::Native, "invalid legacy packed block data");
    assert_eq!(fs::read(root.join(FULL_FILE)).unwrap(), before);
    assert!(!root.join(STORE_DIR).exists());
}

#[test]
fn validates_117_biomes_before_the_fixer_can_replace_them() {
    for (biomes, valid) in [
        (Tag::IntArray(vec![1; 1024]), true),
        (Tag::ByteArray(vec![1; 1024]), true),
        (Tag::IntArray(vec![1; 256]), false),
        (Tag::String("not a biome array".into()), false),
        (Tag::IntArray(vec![176; 1024]), false),
        (Tag::IntArray(vec![257; 1024]), false),
        (Tag::IntArray(vec![-255; 1024]), false),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let world = directory.path();
        fs::File::create(world.join("level.dat")).unwrap();
        fs::File::create(world.join("session.lock")).unwrap();
        save::write_world_gen_settings(world, 42, Default::default()).unwrap();
        let dimension = world.join("dimensions/minecraft/overworld");
        let root = dimension.as_path();
        let mut chunk = legacy_chunk(TARGET, "full", Some(vec![0; 256]));
        let Some(Tag::Compound(level)) = chunk.tag.get_mut("Level") else {
            panic!("expected a legacy Level")
        };
        level.insert("Biomes".into(), biomes);
        write(root, FULL_FILE, TARGET, &chunk);
        if valid {
            run(root, Format::Native);
        } else {
            let before = fs::read(root.join(FULL_FILE)).unwrap();
            failure(root, Format::Native, "invalid legacy Biomes array");
            assert_eq!(fs::read(root.join(FULL_FILE)).unwrap(), before);
            assert!(!root.join(STORE_DIR).exists());
        }
    }
}

#[test]
fn refuses_legacy_layout_without_touching_the_source() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    fs::File::create(world.join("level.dat")).unwrap();
    fs::File::create(world.join("session.lock")).unwrap();
    for root in [world.to_owned(), world.join("DIM-1"), world.join("DIM1")] {
        fixture(&root);
        let before = fs::read(root.join(FULL_FILE)).unwrap();
        failure(&root, Format::Native, "open the world in Horizon once");
        assert_eq!(fs::read(root.join(FULL_FILE)).unwrap(), before);
        assert!(!root.join(STORE_DIR).exists());
        assert!(!root.join("chunks.anvil.backup").exists());
    }
}

fn first_section(root: &mut Tag) -> &mut Tag {
    let Tag::List(sections) = root.get_mut("sections").unwrap() else {
        panic!("expected sections");
    };
    &mut sections[0]
}

fn palette<'a>(section: &'a mut Tag, container: &str) -> &'a mut Vec<Tag> {
    let Some(Tag::List(palette)) = section
        .get_mut(container)
        .and_then(|tag| tag.get_mut("palette"))
    else {
        panic!("expected {container} palette");
    };
    palette
}

#[test]
fn rejects_lossy_full_anvil_decodes() {
    type Corruption = (&'static str, fn(&mut Tag));
    let cases: [Corruption; 11] = [
        ("unknown block state test:missing", |root| {
            palette(first_section(root), "block_states")[0] = Tag::String("test:missing".into());
        }),
        ("unresolved properties", |root| {
            palette(first_section(root), "block_states")[0] = Tag::compound([
                ("id", Tag::String("minecraft:stone".into())),
                (
                    "properties",
                    Tag::compound([("missing", Tag::String("true".into()))]),
                ),
            ]);
        }),
        ("unknown biome test:missing", |root| {
            palette(first_section(root), "biomes")[0] = Tag::String("test:missing".into());
        }),
        ("block_states: invalid packed data", |root| {
            let Tag::LongArray(data) = first_section(root)
                .get_mut("block_states")
                .unwrap()
                .get_mut("data")
                .unwrap()
            else {
                panic!("expected packed block data");
            };
            data[0] |= 15;
        }),
        ("biomes: invalid packed data", |root| {
            palette(first_section(root), "biomes").push(Tag::String("minecraft:plains".into()));
        }),
        ("duplicate section Y", |root| {
            let Tag::List(sections) = root.get_mut("sections").unwrap() else {
                panic!("expected sections");
            };
            sections.push(sections[0].clone());
        }),
        ("outside the dimension height", |root| {
            *first_section(root).get_mut("Y").unwrap() = Tag::Byte(100);
        }),
        ("tick outside its chunk", |root| {
            let Tag::List(ticks) = root.get_mut("block_ticks").unwrap() else {
                panic!("expected ticks");
            };
            *ticks[0].get_mut("x").unwrap() = Tag::Int(0);
        }),
        ("unknown tick id test:missing", |root| {
            let Tag::List(ticks) = root.get_mut("fluid_ticks").unwrap() else {
                panic!("expected ticks");
            };
            *ticks[0].get_mut("i").unwrap() = Tag::String("test:missing".into());
        }),
        ("block entity test:missing", |root| {
            let Tag::List(entities) = root.get_mut("block_entities").unwrap() else {
                panic!("expected block entities");
            };
            let mut duplicate = entities[0].clone();
            *duplicate.get_mut("id").unwrap() = Tag::String("test:missing".into());
            entities.push(duplicate);
        }),
        ("invalid structure reference", |root| {
            *root
                .get_mut("structures")
                .unwrap()
                .get_mut("References")
                .unwrap() = Tag::compound([
                ("test:kept", Tag::LongArray(vec![0])),
                ("test:dropped", Tag::Int(1)),
            ]);
        }),
    ];
    for (reason, corrupt) in cases {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let [mut full, ..] = fixture(root);
        corrupt(&mut full.tag);
        let context = tables();
        assert!(
            save::decode_saved_full(&full, &context).is_some(),
            "tolerant load: {reason}"
        );
        let file = root.join(FULL_FILE);
        let mut writable = RegionFile::open_writable(&file, false).unwrap();
        writable
            .write(ChunkPos::new(TARGET.0, TARGET.1), &compressed(&full))
            .unwrap();
        writable.sync().unwrap();
        drop(writable);
        let before = fs::read(&file).unwrap();
        let error = convert_dimension(root, Format::Native, &context, Options::default(), |_| {})
            .expect_err(reason);
        assert!(error.to_string().starts_with("region (-2, 3): "), "{error}");
        assert!(
            error.to_string().contains(reason),
            "expected {reason}, got {error}"
        );
        assert_eq!(fs::read(&file).unwrap(), before);
        assert!(!root.join(STORE_DIR).exists());
        assert!(!root.join("chunks.anvil.backup").exists());
    }
}

#[test]
fn unknown_ids_that_stay_in_nbt_survive_conversion() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let [mut full, ..] = fixture(root);
    let Tag::List(entities) = full.tag.get_mut("block_entities").unwrap() else {
        panic!("expected block entities");
    };
    *entities[0].get_mut("id").unwrap() = Tag::String("test:missing".into());
    *full.tag.get_mut("structures").unwrap() = Tag::compound([
        (
            "References",
            Tag::compound([("test:unknown", Tag::LongArray(vec![0]))]),
        ),
        (
            "starts",
            Tag::compound([("test:unknown", Tag::compound([("custom", Tag::Int(7))]))]),
        ),
    ]);
    let mut file = RegionFile::open_writable(root.join(FULL_FILE), false).unwrap();
    file.write(ChunkPos::new(TARGET.0, TARGET.1), &compressed(&full))
        .unwrap();
    file.sync().unwrap();
    drop(file);
    run(root, Format::Native);
    run(root, Format::Anvil);
    let converted = read(root, FULL_FILE, TARGET);
    for key in ["block_entities", "structures"] {
        assert_eq!(converted.tag.get(key), full.tag.get(key));
    }
}

fn block_entity_at(
    id: &str,
    offset: i32,
    fields: impl IntoIterator<Item = (&'static str, Tag)>,
) -> Tag {
    Tag::compound(
        [
            ("id", Tag::String(id.into())),
            ("x", Tag::Int(TARGET.0 * 16 + offset)),
            ("y", Tag::Int(SHAPE.min_y)),
            ("z", Tag::Int(TARGET.1 * 16)),
            ("components", Tag::Compound(Default::default())),
            ("keepPacked", Tag::Byte(0)),
        ]
        .into_iter()
        .chain(fields),
    )
}

fn entity_chunk(root: &Path, blocks: &[&str], entities: Vec<Tag>, carving_mask: bool) {
    let context = tables();
    let mut column = chunk(TARGET, 1);
    for (offset, id) in blocks.iter().enumerate() {
        let state = context.registry.default_state(id).unwrap();
        column.set(offset as i32, SHAPE.min_y, 0, state.0);
    }
    let mut source = save::encode_with(
        &column,
        context.registry,
        context.biomes,
        context.tables,
        SHAPE,
    );
    let Tag::Compound(fields) = &mut source.tag else {
        panic!("expected a chunk compound");
    };
    fields.insert("block_entities".into(), Tag::List(entities));
    if carving_mask {
        fields.insert("CarvingMask".into(), Tag::LongArray(vec![15]));
    }
    write(root, FULL_FILE, TARGET, &source);
}

#[test]
fn comparator_and_unknown_raw_nbt_survive_decoded_entities_reordering() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let comparator = block_entity_at("minecraft:comparator", 0, [("OutputSignal", Tag::Int(0))]);
    let raw = block_entity_at("test:unregistered", 1, [("opaque", Tag::Int(41))]);
    let chest = block_entity_at("minecraft:chest", 2, [("Items", Tag::List(vec![]))]);
    entity_chunk(
        root,
        &["minecraft:comparator", "minecraft:chest", "minecraft:chest"],
        vec![comparator.clone(), raw.clone(), chest.clone()],
        false,
    );
    run(root, Format::Native);
    run(root, Format::Anvil);
    let output = read(root, FULL_FILE, TARGET);
    let Some(Tag::List(entities)) = output.tag.get("block_entities") else {
        panic!("expected block entities");
    };
    assert_eq!(entities.len(), 3);
    assert!(entities.contains(&comparator));
    assert!(entities.contains(&raw));
    let saved_chest = entities
        .iter()
        .find(|tag| tag.get("x") == chest.get("x"))
        .unwrap();
    assert_eq!(saved_chest.get("id"), chest.get("id"));
    assert_eq!(saved_chest.get("Items"), chest.get("Items"));
}

#[test]
fn trial_spawner_keeps_named_poison_skeleton_configs() {
    use horizon_client_lib::mobs::trial_spawner;

    let directory = tempfile::tempdir().unwrap();
    let resources = directory.path().join("resources");
    let configs =
        resources.join("data/minecraft/trial_spawner/trial_chamber/ranged/poison_skeleton");
    fs::create_dir_all(&configs).unwrap();
    fs::write(configs.join("normal.json"), "{}").unwrap();
    fs::write(configs.join("ominous.json"), r#"{"spawn_range":5}"#).unwrap();
    trial_spawner::load_registry(&resources);

    let root = directory.path().join("dimension");
    let spawner = block_entity_at(
        "minecraft:trial_spawner",
        0,
        [
            (
                "normal_config",
                Tag::String("minecraft:trial_chamber/ranged/poison_skeleton/normal".into()),
            ),
            (
                "ominous_config",
                Tag::String("minecraft:trial_chamber/ranged/poison_skeleton/ominous".into()),
            ),
        ],
    );
    entity_chunk(
        &root,
        &["minecraft:trial_spawner"],
        vec![spawner.clone()],
        false,
    );
    run(&root, Format::Native);
    run(&root, Format::Anvil);
    let output = read(&root, FULL_FILE, TARGET);
    assert_eq!(
        output.tag.get("block_entities"),
        Some(&Tag::List(vec![spawner]))
    );
}

fn refuses_unresolved_block_entity(id: &str, entity: Tag, context: &BackendContext<'_>) {
    let directory = tempfile::tempdir().unwrap();
    let anvil = directory.path().join("anvil");
    entity_chunk(&anvil, &[id], vec![entity.clone()], false);
    let native = directory.path().join("native");
    let backend = open_native_store(&native.join(STORE_DIR)).unwrap();
    let mut full = chunk(TARGET, 1);
    let state = context.registry.default_state(id).unwrap();
    full.set(0, SHAPE.min_y, 0, state.0);
    Arc::make_mut(full.saved.as_mut().unwrap())
        .block_entities
        .push(entity.clone());
    backend
        .write(
            "region",
            &[(TARGET, BackendRecord::Chunk(&full, tables(), None))],
        )
        .unwrap();
    let raw = backend
        .read_tag("region", TARGET.0, TARGET.1)
        .unwrap()
        .unwrap();
    assert_eq!(
        raw.tag.get("block_entities"),
        Some(&Tag::List(vec![entity]))
    );
    drop(backend);

    for (root, into) in [(&anvil, Format::Native), (&native, Format::Anvil)] {
        let result = convert_dimension(root, into, context, Options::default(), |_| {});
        assert!(
            matches!(&result, Err(error) if error.to_string().contains(&format!("block entity {id}"))),
            "conversion to {into:?} should refuse {id}: {result:?}"
        );
    }
    assert!(anvil.join(FULL_FILE).is_file());
    assert!(native.join(STORE_DIR).is_dir());
    assert!(!anvil.join(STORE_DIR).exists());
    assert!(!native.join("region").exists());
}

#[test]
fn refuses_trial_spawner_with_missing_config_in_both_directions() {
    let id = "minecraft:trial_spawner";
    let entity = block_entity_at(
        id,
        0,
        [("normal_config", Tag::String("test:missing_config".into()))],
    );
    refuses_unresolved_block_entity(id, entity, &tables());
}

#[test]
fn refuses_chest_lock_with_missing_item_tag_in_both_directions() {
    let id = "minecraft:chest";
    let context = context();
    let save_tables = save_tables(context.registry);
    save_tables.install_component_item_tags(&["minecraft:logs".into()]);
    let context = BackendContext {
        tables: Some(&save_tables),
        ..context
    };
    let components = Tag::compound([(
        "minecraft:lock",
        Tag::compound([("items", Tag::String("#test:keys".into()))]),
    )]);
    let mut entity = block_entity_at(id, 0, [("Items", Tag::List(vec![]))]);
    *entity.get_mut("components").unwrap() = components;
    refuses_unresolved_block_entity(id, entity, &context);
}

#[test]
fn refuses_to_discard_a_stale_chest_with_items() {
    let directory = tempfile::tempdir().unwrap();
    let resources = directory.path().join("resources");
    fs::create_dir(&resources).unwrap();
    fs::write(
        resources.join("gameplay-facts.json"),
        br#"{"states":[{"id":0},{"id":1},{"id":2,"block_entity":true},{"id":3,"block_entity":true},{"id":4,"block_entity":true}]}"#,
    )
    .unwrap();
    fs::write(
        resources.join("block-behaviours.json"),
        br#"{"states":[[0,0],[0,0],[0,0],[0,0],[0,0]],"blocks":[
            {"name":"minecraft:air","class":["AirBlock"]},
            {"name":"minecraft:stone","class":["Block"]},
            {"name":"minecraft:chest","class":["ChestBlock"]},
            {"name":"minecraft:comparator","class":["ComparatorBlock"]},
            {"name":"minecraft:trial_spawner","class":["TrialSpawnerBlock"]}
        ]}"#,
    )
    .unwrap();
    let fixture = context();
    let facts = horizon_client_lib::blocks::BlockFacts::load(&resources, fixture.registry).unwrap();
    let tables = save_tables(fixture.registry).with_block_entities(&facts);
    let context = BackendContext {
        tables: Some(&tables),
        ..fixture
    };
    for (name, items, has_items) in [
        (
            "populated",
            vec![Tag::compound([
                ("Slot", Tag::Byte(0)),
                ("id", Tag::String("minecraft:stone".into())),
                ("count", Tag::Int(1)),
            ])],
            true,
        ),
        ("empty", Vec::new(), false),
    ] {
        let root = &directory.path().join(name);
        let chest = block_entity_at("minecraft:chest", 0, [("Items", Tag::List(items))]);
        entity_chunk(root, &["minecraft:stone"], vec![chest], false);
        let result = convert_dimension(root, Format::Native, &context, Options::default(), |_| {});
        if has_items {
            let error = result.unwrap_err();
            assert!(
                error.to_string().contains("would change or be discarded"),
                "{error}"
            );
            assert!(root.join(FULL_FILE).is_file());
            assert!(!root.join(STORE_DIR).exists());
        } else {
            assert!(matches!(result.unwrap(), Outcome::Converted(_)));
        }
    }
}

#[test]
fn refuses_malformed_proto_headers_before_publishing() {
    for (field, invalid, expected) in [
        (
            "status",
            Some(Tag::String("minecraft:unknown".into())),
            "status",
        ),
        ("structures", None, "invalid saved structure starts"),
        ("xPos", Some(Tag::Int(PROTO.0 + 1)), "coordinates disagree"),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut malformed = proto(chunk(PROTO, 1));
        let Tag::Compound(fields) = &mut malformed.tag else {
            panic!("expected a chunk compound");
        };
        if let Some(invalid) = invalid {
            fields.insert(field.into(), invalid);
        } else {
            fields.retain(|key, _| key.to_string_lossy() != field);
        }
        write(root, PROTO_FILE, PROTO, &malformed);
        failure(root, Format::Native, expected);
        assert_eq!(read(root, PROTO_FILE, PROTO), malformed);
        assert!(!root.join(STORE_DIR).exists());
    }
}

#[test]
fn refuses_anvil_entity_record_without_an_entity_list() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let malformed = tag([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("Position", Tag::IntArray(vec![ENTITY.0, ENTITY.1])),
        ("Entities", Tag::Int(1)),
    ]);
    write(root, ENTITY_FILE, ENTITY, &malformed);
    failure(root, Format::Native, "no Entities list");
    assert_eq!(read(root, ENTITY_FILE, ENTITY), malformed);
    assert!(!root.join(STORE_DIR).exists());
}

#[test]
fn refuses_anvil_poi_record_with_invalid_sections() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let malformed = tag([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("Sections", Tag::Int(1)),
    ]);
    write(root, POI_FILE, POI, &malformed);
    failure(root, Format::Native, "invalid saved POI sections");
    assert_eq!(read(root, POI_FILE, POI), malformed);
    assert!(!root.join(STORE_DIR).exists());
}

#[test]
fn refuses_short_pre_flattening_blocks_array() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let section = Tag::compound([
        ("Y", Tag::Byte(0)),
        ("Blocks", Tag::ByteArray(vec![1; 16])),
        ("Data", Tag::ByteArray(vec![0; 2048])),
    ]);
    let legacy = tag([
        ("DataVersion", Tag::Int(1343)),
        (
            "Level",
            Tag::compound([
                ("xPos", Tag::Int(TARGET.0)),
                ("zPos", Tag::Int(TARGET.1)),
                ("TerrainPopulated", Tag::Byte(1)),
                ("Sections", Tag::List(vec![section])),
            ]),
        ),
    ]);
    write(root, FULL_FILE, TARGET, &legacy);
    failure(root, Format::Native, "invalid pre-flattening Blocks array");
    assert!(!root.join(STORE_DIR).exists());
}

#[test]
fn refuses_malformed_pre_flattening_nibble_arrays() {
    let context = BackendContext {
        shape: save::LevelShape::NETHER,
        ..tables()
    };
    for (name, value) in [
        ("Add", Tag::String("bad".into())),
        ("Data", Tag::ByteArray(vec![0; 16])),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut section = Tag::compound([
            ("Y", Tag::Byte(0)),
            ("Blocks", Tag::ByteArray(vec![1; 4096])),
            ("Data", Tag::ByteArray(vec![0; 2048])),
        ]);
        let Tag::Compound(fields) = &mut section else {
            unreachable!()
        };
        fields.insert(name.into(), value);
        let legacy = tag([
            ("DataVersion", Tag::Int(1343)),
            (
                "Level",
                Tag::compound([
                    ("xPos", Tag::Int(TARGET.0)),
                    ("zPos", Tag::Int(TARGET.1)),
                    ("TerrainPopulated", Tag::Byte(1)),
                    ("Sections", Tag::List(vec![section])),
                ]),
            ),
        ]);
        write(root, FULL_FILE, TARGET, &legacy);
        let error = convert_dimension(root, Format::Native, &context, Options::default(), |_| {})
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("invalid pre-flattening {name} array")),
            "{name}: {error}"
        );
        assert!(!root.join(STORE_DIR).exists(), "{name}");
    }
}

#[test]
fn installed_dimension_with_only_level_dat_old_requires_world_session_lock() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    fs::write(world.join("level.dat_old"), b"old").unwrap();
    let root = world.join("dimensions/minecraft/the_nether");
    fixture(&root);
    failure(&root, Format::Native, "has no session.lock");
    assert!(!root.join("session.lock").exists());
    assert!(!root.join(STORE_DIR).exists());
}

#[test]
fn export_never_repairs_an_unclean_native_source() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let store = root.join(STORE_DIR);
    let backend = open_native_store(&store).unwrap();
    super::write_chunk(&backend, &chunk(TARGET, 7)).unwrap();
    let commit = store.join("commit.sec");
    let dirty = fs::read(&commit).unwrap();
    drop(backend);
    fs::write(&commit, &dirty).unwrap();
    let region = store.join("r.-1.0.sr");
    let before = fs::read(&region).unwrap();
    failure(root, Format::Anvil, "needs recovery");
    assert_eq!(fs::read(&commit).unwrap(), dirty);
    assert_eq!(fs::read(&region).unwrap(), before);
    assert!(!root.join("region").exists());
    assert!(!root.join("chunks.horizon.backup").exists());

    fs::remove_file(&commit).unwrap();
    failure(root, Format::Anvil, "needs recovery");
    assert!(!commit.exists());
    assert_eq!(fs::read(&region).unwrap(), before);
}

#[test]
fn native_nbt_full_chunk_gets_the_strict_export_checks() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let backend = open_native_store(&root.join(STORE_DIR)).unwrap();
    let context = tables();
    let mut full = save::encode_with(
        &chunk(TARGET, 1),
        context.registry,
        context.biomes,
        context.tables,
        SHAPE,
    );
    let Tag::Compound(fields) = &mut full.tag else {
        panic!("expected a chunk compound");
    };
    fields.insert(
        "entities".into(),
        Tag::List(vec![Tag::compound([(
            "id",
            Tag::String("minecraft:pig".into()),
        )])]),
    );
    backend
        .write("region", &[(TARGET, BackendRecord::Tag(&full))])
        .unwrap();
    drop(backend);

    failure(root, Format::Anvil, "legacy inline entities");
    assert!(root.join(STORE_DIR).is_dir());
    assert!(!root.join("region").exists());
}

#[test]
fn native_legacy_overworld_chunk_needs_generator_settings_for_anvil() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    fs::File::create(world.join("level.dat")).unwrap();
    fs::File::create(world.join("session.lock")).unwrap();
    let dimension = world.join("dimensions/minecraft/overworld");
    let root = dimension.as_path();
    let backend = open_native_store(&root.join(STORE_DIR)).unwrap();
    let legacy = legacy_chunk(TARGET, "full", Some(vec![0; 256]));
    backend
        .write("region", &[(TARGET, BackendRecord::Tag(&legacy))])
        .unwrap();
    drop(backend);

    failure(root, Format::Anvil, "requires world generator settings");
    assert!(root.join(STORE_DIR).is_dir());
    assert!(!root.join("region").exists());

    save::write_world_gen_settings(world, 42, Default::default()).unwrap();
    let Outcome::Converted(report) = run(root, Format::Anvil) else {
        panic!("expected new conversion")
    };
    assert_eq!((report.native_chunks, report.nbt_chunks), (0, 1));
    let output = read(root, FULL_FILE, TARGET);
    assert_eq!(output.tag.get("DataVersion"), Some(&Tag::Int(DATA_VERSION)));
    assert!(output.tag.get("Level").is_none());
}

#[test]
fn native_to_anvil_refuses_blocks_in_padding_sections() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let shape = save::LevelShape::NETHER;
    let context = || BackendContext { shape, ..tables() };
    let backend = NativeBackend::open(
        Arc::new(RealVfs::new(SyncMode::Fsync)),
        &root.join(STORE_DIR),
        shape,
        Arc::default(),
    )
    .unwrap();
    let mut chunk = Chunk::with_layout(TARGET.0, TARGET.1, shape.column());
    chunk.set(0, -16, 0, 1);
    backend
        .write(
            "region",
            &[(TARGET, BackendRecord::Chunk(&chunk, context(), None))],
        )
        .unwrap();
    drop(backend);

    let error =
        convert_dimension(root, Format::Anvil, &context(), Options::default(), |_| {}).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("section Y -1: block state outside the dimension height"),
        "{error}"
    );
    assert!(root.join(STORE_DIR).is_dir());
    assert!(!root.join("region").exists());
    assert!(!root.join("chunks.horizon.backup").exists());
}

#[test]
fn obsolete_full_chunk_carving_mask_does_not_block_conversion() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    entity_chunk(root, &[], vec![], true);
    run(root, Format::Native);
    run(root, Format::Anvil);
    assert!(
        read(root, FULL_FILE, TARGET)
            .tag
            .get("CarvingMask")
            .is_none()
    );
}

#[test]
fn damaged_anvil_record_is_not_skipped_or_replaced() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fixture(root);
    let path = root.join(FULL_FILE);
    let clean = fs::read(&path).unwrap();
    for (offset, replacement, error) in [
        (4 * 126, 255, "invalid Anvil sector"),
        (8192 + 4, 99, "unsupported region compression ID 99"),
    ] {
        let mut damaged = clean.clone();
        damaged[offset] = replacement;
        fs::write(&path, &damaged).unwrap();
        let fault = convert_dimension(root, Format::Native, &tables(), Options::default(), |_| {})
            .unwrap_err();
        assert!(fault.to_string().contains(error), "{fault}");
        assert_eq!(fs::read(&path).unwrap(), damaged);
        assert!(!root.join(STORE_DIR).exists());
        assert!(!root.join("chunks.anvil.backup").exists());
    }
}

fn failure(root: &Path, into: Format, expected: &str) {
    let error = convert_dimension(root, into, &tables(), Options::default(), |_| {}).unwrap_err();
    assert!(error.to_string().contains(expected), "{error}");
}

#[test]
fn refuses_a_world_session_lock_and_a_factory_lease() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    let root = world.join("dimensions/minecraft/overworld");
    fixture(&root);
    fs::File::create(world.join("level.dat")).unwrap();
    let lock = SessionLock::acquire(world).unwrap();
    failure(&root, Format::Native, "already open");
    drop(lock);
    run(&root, Format::Native);
    fs::remove_file(world.join("level.dat")).unwrap();
    save::Level::default().write_new_native(world).unwrap();
    let backend = factory()(world, &root, SHAPE).unwrap().unwrap();
    failure(&root, Format::Anvil, "already open");
    drop(backend);
    run(&root, Format::Anvil);
}

#[test]
fn nested_dimension_uses_the_actual_world_lock() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    let root = world.join("dimensions/mod/realm/dimensions/zone/deep");
    fixture(&root);
    fs::File::create(world.join("level.horizon.dat")).unwrap();
    let lock = SessionLock::acquire(world).unwrap();
    failure(&root, Format::Native, "already open");
    drop(lock);
    assert_eq!(
        convert::dimension_id(&root).unwrap().as_deref(),
        Some("mod:realm/dimensions/zone/deep")
    );
    assert!(!root.join("session.lock").exists());
    run(&root, Format::Native);
}

#[test]
fn world_lock_is_used_during_the_level_dat_rotation() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    let root = world.join("dimensions/minecraft/overworld");
    fixture(&root);
    let _lock = SessionLock::acquire(world).unwrap();
    let old = world.join("level.dat_old");
    fs::File::create(&old).unwrap();
    failure(&root, Format::Native, "already open");
    fs::remove_file(&old).unwrap();
    failure(&root, Format::Native, "already open");
    assert!(!root.join("session.lock").exists());
    assert!(!root.join(STORE_DIR).exists());
}

#[test]
fn refuses_ambiguous_world_roots() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    let nested = world.join("dimensions/mod/realm");
    let root = nested.join("dimensions/zone/deep");
    fixture(&root);
    fs::File::create(world.join("level.dat")).unwrap();
    fs::File::create(nested.join("level.horizon.dat")).unwrap();
    failure(&root, Format::Native, "ambiguous dimension path");
    #[cfg(unix)]
    {
        let aliases = tempfile::tempdir().unwrap();
        let alias = aliases.path().join("alias");
        std::os::unix::fs::symlink(nested, &alias).unwrap();
        failure(
            &alias.join("dimensions/zone/deep"),
            Format::Native,
            "ambiguous dimension path",
        );
    }
}

#[cfg(unix)]
#[test]
fn refuses_leaf_and_intermediate_symlinks_below_the_world_root() {
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir().unwrap();
    let world = directory.path().join("world");
    let outside = directory.path().join("outside");
    let target = outside.join("realm");
    fixture(&target);
    let dimensions = world.join("dimensions");
    fs::create_dir_all(dimensions.join("mod")).unwrap();
    fs::File::create(world.join("level.dat")).unwrap();
    let _lock = SessionLock::acquire(&world).unwrap();
    symlink(&target, dimensions.join("mod/realm")).unwrap();
    symlink(&outside, dimensions.join("other")).unwrap();
    for root in [dimensions.join("mod/realm"), dimensions.join("other/realm")] {
        failure(&root, Format::Native, "symlink below the world root");
        assert!(!target.join("session.lock").exists());
        assert!(!target.join(STORE_DIR).exists());
    }
}

#[test]
fn refuses_mixed_storage_and_occupied_output() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fixture(root);
    fs::create_dir(root.join(STORE_DIR)).unwrap();
    failure(root, Format::Native, "both native and Anvil");
    failure(root, Format::Anvil, "both native and Anvil");
    fs::remove_dir(root.join(STORE_DIR)).unwrap();
    fs::create_dir(root.join("chunks.anvil.backup")).unwrap();
    failure(root, Format::Native, "output already exists");
    fs::remove_dir(root.join("chunks.anvil.backup")).unwrap();
    run(root, Format::Native);
    failure(root, Format::Native, "output already exists");
    fs::create_dir(root.join("poi")).unwrap();
    failure(root, Format::Anvil, "output already exists");
}

#[test]
#[ignore = "daily"]
fn refuses_a_native_store_written_with_a_different_registry() {
    if let Some(root) = std::env::var_os("HORIZON_CONVERT_FLUID_MISMATCH") {
        register_mod_fluid(ModFluidType {
            id: "test:oil".into(),
            flowing_id: "test:flowing_oil".into(),
            bucket: None,
            entities: None,
            rules: ModFluidRules {
                tick_delay: 20,
                drop_off: 2,
                slope_find_distance: 2,
                converts_to_source: false,
            },
        })
        .unwrap();
        let root = Path::new(&root);
        // Without the persisted fluid table map, a different fluid table must be refused.
        failure(root, Format::Anvil, "fluid table mismatch");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fixture(root);
    run(root, Format::Native);

    // A reordered block registry that still contains every block in the fixture remaps cleanly
    // using the persisted registry map.
    let reordered_dir = tempfile::tempdir().unwrap();
    let reordered_root = reordered_dir.path();
    fixture(reordered_root);
    run(reordered_root, Format::Native);
    let (reordered_reg, _) = BlockRegistry::from_facts_json_bytes(
        br#"{"states":[
        ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
        ["minecraft:chest",false,false,"",{"id":"minecraft:chest"}],
        ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}]
    ],"defaults":{"minecraft:air":0,"minecraft:chest":1,"minecraft:stone":2}}"#,
    )
    .unwrap();
    let reordered: &'static BlockRegistry = Box::leak(Box::new(reordered_reg));
    let reordered_tables = save_tables(reordered);
    let reordered_ctx = BackendContext {
        registry: reordered,
        tables: Some(&reordered_tables),
        ..tables()
    };
    convert_dimension(
        reordered_root,
        Format::Anvil,
        &reordered_ctx,
        Options::default(),
        |_| {},
    )
    .unwrap();
    // Independently verify the exported Anvil chunk's block tick still names minecraft:stone.
    let exported_anvil = read(reordered_root, FULL_FILE, TARGET);
    let Some(Tag::List(ticks)) = exported_anvil.tag.get("block_ticks") else {
        panic!("expected exported block_ticks");
    };
    assert_eq!(ticks.len(), 1);
    assert_eq!(
        ticks[0].get("i"),
        Some(&Tag::String("minecraft:stone".into()))
    );

    // A registry missing a block referenced by the store (chest) is refused even with the map.
    let (missing_chest, _) = BlockRegistry::from_facts_json_bytes(
        br#"{"states":[
        ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
        ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}]
    ],"defaults":{"minecraft:air":0,"minecraft:stone":1}}"#,
    )
    .unwrap();
    let missing_ctx = BackendContext {
        registry: &missing_chest,
        ..tables()
    };
    let error = convert_dimension(
        root,
        Format::Anvil,
        &missing_ctx,
        Options::default(),
        |_| {},
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("block state table mismatch"),
        "{error}"
    );
    assert!(root.join(STORE_DIR).is_dir());
    assert!(!root.join("region").exists());
    assert!(!root.join("chunks.horizon.backup").exists());

    // Without the persisted registry maps (e.g. a store written without them), every table
    // mismatch (blocks, biomes, fluids) is refused.
    for entry in fs::read_dir(root.join(STORE_DIR)).unwrap() {
        let path = entry.unwrap().path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("reg.") && name.ends_with(".bin"))
        {
            fs::remove_file(path).unwrap();
        }
    }

    let wrong = BackendContext {
        registry: reordered,
        tables: Some(&reordered_tables),
        ..tables()
    };
    let error =
        convert_dimension(root, Format::Anvil, &wrong, Options::default(), |_| {}).unwrap_err();
    assert!(
        error.to_string().contains("block state table mismatch"),
        "{error}"
    );
    assert!(root.join(STORE_DIR).is_dir());
    assert!(!root.join("region").exists());
    assert!(!root.join("chunks.horizon.backup").exists());

    let resources = tempfile::tempdir().unwrap();
    let biomes = resources.path().join("data/minecraft/worldgen/biome");
    fs::create_dir_all(&biomes).unwrap();
    fs::write(biomes.join("plains.json"), "{}").unwrap();
    fs::write(biomes.join("desert.json"), "{}").unwrap();
    let biomes = Biomes::load_for_server(
        &horizon_assets::resource_source::ResourceRoot::directory(resources.path().to_owned()),
    )
    .unwrap();
    let wrong = BackendContext {
        biomes: &biomes,
        ..tables()
    };
    let error =
        convert_dimension(root, Format::Anvil, &wrong, Options::default(), |_| {}).unwrap_err();
    assert!(
        error.to_string().contains("biome table mismatch"),
        "{error}"
    );

    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--include-ignored",
            "--exact",
            "tests::conversion::refuses_a_native_store_written_with_a_different_registry",
        ])
        .env("HORIZON_CONVERT_FLUID_MISMATCH", root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(!root.join("region").exists());
}

#[test]
fn exports_the_current_native_chunk_with_its_delta() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let backend = open_native_store(&root.join(STORE_DIR)).unwrap();
    let mut full = chunk(TARGET, 1);
    backend
        .write(
            "region",
            &[(TARGET, BackendRecord::Chunk(&full, tables(), None))],
        )
        .unwrap();
    change(&mut full, 2);
    backend
        .write(
            "region",
            &[(TARGET, BackendRecord::Chunk(&full, tables(), None))],
        )
        .unwrap();
    assert!(backend.store.contains_key(part(TARGET)).unwrap());
    drop(backend);
    run(root, Format::Anvil);
    let context = tables();
    assert_eq!(
        read(root, FULL_FILE, TARGET),
        save::encode_with(
            &full,
            context.registry,
            context.biomes,
            context.tables,
            SHAPE
        )
    );
}

#[test]
fn native_tick_outside_its_chunk_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let backend = open_native_store(&root.join(STORE_DIR)).unwrap();
    let mut full = chunk(TARGET, 1);
    Arc::make_mut(full.saved.as_mut().unwrap())
        .block_ticks
        .push(SavedTick {
            kind: TickTypeId(1),
            pos: BlockPos::new(0, 0, 0),
            delay: 8,
            priority: TickPriority::Normal,
        });
    backend
        .write(
            "region",
            &[(TARGET, BackendRecord::Chunk(&full, tables(), None))],
        )
        .unwrap();
    drop(backend);
    failure(root, Format::Anvil, "native tick outside its chunk");
    assert!(root.join(STORE_DIR).exists());
    assert!(!root.join("region").exists());
    assert!(!root.join("chunks.horizon.backup").exists());
}

#[test]
fn verification_refuses_changed_nbt_in_either_direction() {
    for into in [Format::Native, Format::Anvil] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fixture(root);
        if into == Format::Anvil {
            run(root, Format::Native);
        }
        let error = convert::convert_inner(
            root,
            into,
            &tables(),
            Options { keep_staging: true },
            |_| {},
            |stage| {
                let changed = tag([
                    ("DataVersion", Tag::Int(DATA_VERSION)),
                    ("Entities", Tag::List(Vec::new())),
                ]);
                match into {
                    Format::Native => {
                        let backend = open_native_store(&stage.join(STORE_DIR))?;
                        backend.write("entities", &[(ENTITY, BackendRecord::Tag(&changed))])?;
                    }
                    Format::Anvil => {
                        let mut file = RegionFile::open_writable(stage.join(ENTITY_FILE), false)?;
                        file.write(ChunkPos::new(ENTITY.0, ENTITY.1), &compressed(&changed))?;
                        file.sync()?;
                    }
                }
                Ok(())
            },
            || {},
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("verification failed: vanilla NBT differs"),
            "{error}"
        );
        assert!(error.to_string().contains("staging retained at"));
        if into == Format::Anvil {
            save::Level::default().write_new_native(root).unwrap();
        }
        assert_eq!(
            factory()(root, root, SHAPE).unwrap().is_some(),
            into == Format::Anvil
        );
    }
}

#[test]
fn keeps_staging_if_a_journal_cannot_be_published() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fixture(root);
    let original = fs::read(root.join(FULL_FILE)).unwrap();
    let error = convert::convert_inner(
        root,
        Format::Native,
        &tables(),
        Options { keep_staging: true },
        |_| {},
        |stage| {
            fs::write(stage.join("backup"), b"obstruction")?;
            Ok(())
        },
        || {},
    )
    .unwrap_err();
    let retained = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".chunk-convert-staging-")
        })
        .unwrap();
    let retained = fs::canonicalize(retained).unwrap();
    assert!(
        error
            .to_string()
            .contains(&format!("staging retained at {}", retained.display()))
    );
    assert!(retained.join(STORE_DIR).is_dir());
    assert_eq!(fs::read(root.join(FULL_FILE)).unwrap(), original);
    assert!(!root.join(".chunk-convert-to-native").exists());
}

#[test]
fn crash_child() {
    let Some(root) = std::env::var_os("HORIZON_CONVERT_CRASH_ROOT").map(PathBuf::from) else {
        return;
    };
    let into = match std::env::var("HORIZON_CONVERT_CRASH_INTO")
        .unwrap()
        .as_str()
    {
        "Native" => Format::Native,
        "Anvil" => Format::Anvil,
        _ => unreachable!(),
    };
    let crash: usize = std::env::var("HORIZON_CONVERT_CRASH_AT")
        .unwrap()
        .parse()
        .unwrap();
    let mut step = 0;
    convert::convert_inner(
        &root,
        into,
        &tables(),
        Options::default(),
        |_| {},
        |_| {
            if crash == 0 {
                std::process::abort();
            }
            Ok(())
        },
        || {
            step += 1;
            if step == crash {
                std::process::abort();
            }
        },
    )
    .unwrap();
    assert_eq!(step, 20);
}

#[test]
#[ignore = "daily"]
#[cfg(unix)]
fn process_abort_at_every_switch_boundary_recovers_both_ways() {
    use std::{os::unix::process::ExitStatusExt, process::Command};
    for into in [Format::Native, Format::Anvil] {
        for crash in 0..=21 {
            let directory = tempfile::tempdir().unwrap();
            let world = directory.path();
            let root = world.join("dimensions/minecraft/overworld");
            let [full, ..] = fixture(&root);
            drop(SessionLock::acquire(world).unwrap());
            if into == Format::Anvil {
                run(&root, Format::Native);
            }
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "tests::conversion::crash_child",
                ])
                .env("HORIZON_CONVERT_CRASH_ROOT", &root)
                .env("HORIZON_CONVERT_CRASH_INTO", format!("{into:?}"))
                .env("HORIZON_CONVERT_CRASH_AT", crash.to_string())
                .output()
                .unwrap();
            if crash == 21 {
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stdout)
                );
            } else {
                assert_eq!(
                    output.status.signal(),
                    Some(6),
                    "{into:?} step {crash}: {}",
                    String::from_utf8_lossy(&output.stdout)
                );
            }
            if (2..19).contains(&crash) && crash % 2 == 0 {
                assert_eq!(run(&root, into), Outcome::Recovered);
            }
            let open = factory();
            let initial = if crash < 2 {
                into == Format::Anvil
            } else {
                into == Format::Native
            };
            if initial {
                save::Level::default().write_new_native(world).unwrap();
            }
            assert_eq!(
                open(world, &root, SHAPE).unwrap().is_some(),
                initial,
                "{into:?} step {crash}"
            );
            if crash < 2 {
                assert!(matches!(run(&root, into), Outcome::Converted(_)));
            } else {
                failure(&root, into, "output already exists");
            }
            match into {
                Format::Native => {
                    if !initial {
                        save::Level::default().write_new_native(world).unwrap();
                    }
                    let backend = open(world, &root, SHAPE).unwrap().unwrap();
                    assert_eq!(backend.region_chunks(-1, 0).unwrap(), vec![TARGET]);
                    assert!(
                        backend
                            .read_tag("entities", ENTITY.0, ENTITY.1)
                            .unwrap()
                            .is_some()
                    );
                    assert!(backend.read_tag("poi", POI.0, POI.1).unwrap().is_some());
                }
                Format::Anvil => assert_eq!(read(&root, FULL_FILE, TARGET), full),
            }
        }
    }
}

#[test]
fn refuses_converting_any_dimension_of_an_open_or_latched_world() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    let overworld = world.join("dimensions/minecraft/overworld");
    let extra = world.join("dimensions/pack/extra");
    fixture(&overworld);
    fixture(&extra);
    drop(SessionLock::acquire(world).unwrap());
    run(&overworld, Format::Native);
    run(&extra, Format::Native);
    save::Level::default().write_new_native(world).unwrap();

    let open = factory();
    let overworld_backend = open(world, &overworld, SHAPE).unwrap().unwrap();
    failure(&extra, Format::Anvil, "already open");

    overworld_backend.fail_read("region", TARGET.0, TARGET.1, &"injected read error");
    let disabled = open(world, &extra, SHAPE).unwrap().unwrap();
    assert!(disabled.storage_failure().is_some());
    drop(overworld_backend);

    failure(&overworld, Format::Anvil, "latched native storage failure");
    failure(&extra, Format::Anvil, "latched native storage failure");
    assert!(overworld.join(STORE_DIR).is_dir());
    assert!(extra.join(STORE_DIR).is_dir());
    assert!(!overworld.join("region").exists());
    assert!(!extra.join("region").exists());

    drop(disabled);
    run(&extra, Format::Anvil);
    assert!(extra.join(FULL_FILE).is_file());
}

#[test]
fn native_conversion_publishes_sr_without_pending_or_world_metadata_and_rejects_corrupt_regions() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    let root = world.join("dimensions/minecraft/overworld");
    fixture(&root);
    drop(SessionLock::acquire(world).unwrap());

    run(&root, Format::Native);
    assert!(!world.join("level.dat").exists());
    assert!(!world.join(save::NATIVE_LEVEL).exists());
    assert!(!root.join("level.dat").exists());
    assert!(!root.join(save::NATIVE_LEVEL).exists());

    let mut sr_count = 0usize;
    for entry in fs::read_dir(root.join(STORE_DIR)).unwrap() {
        let path = entry.unwrap().path();
        assert_ne!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("pending"),
            "unexpected pending region file: {}",
            path.display()
        );
        if path.extension().and_then(|ext| ext.to_str()) == Some("sr") {
            sr_count += 1;
        }
    }
    assert!(sr_count > 0);

    let region = root.join(STORE_DIR).join("r.-1.0.sr");
    assert!(region.is_file());
    for bytes in [Vec::new(), vec![0u8; 4096]] {
        fs::write(&region, &bytes).unwrap();
        let error = convert_dimension(&root, Format::Anvil, &tables(), Options::default(), |_| {})
            .unwrap_err();
        assert!(
            error.to_string().contains("root")
                || error.to_string().contains("empty")
                || error.to_string().contains("corrupt")
                || error.to_string().contains("invalid"),
            "{error}"
        );
        assert!(root.join(STORE_DIR).is_dir());
        assert!(!root.join("region").exists());
        assert!(!root.join("chunks.horizon.backup").exists());
    }
}

#[test]
fn staging_corruption_and_latched_output_stop_native_conversion_without_publishing() {
    use horizon_chunk_store::sim::{FaultPlan, Op, SimVfs};

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fixture(root);
    let error = convert::convert_inner(
        root,
        Format::Native,
        &tables(),
        Options::default(),
        |_| {},
        |stage| {
            fs::write(stage.join(STORE_DIR).join("r.-1.0.sr"), [])?;
            Ok(())
        },
        || {},
    )
    .unwrap_err();
    assert!(!error.to_string().is_empty());
    assert!(root.join(FULL_FILE).is_file());
    assert!(!root.join(STORE_DIR).exists());
    assert!(!root.join("chunks.anvil.backup").exists());

    let vfs = Arc::new(SimVfs::new());
    let backend = NativeBackend::open(
        vfs.clone(),
        Path::new("stage/chunks.horizon"),
        SHAPE,
        Arc::default(),
    )
    .unwrap();
    vfs.set_faults(FaultPlan {
        ops: Op::Sync.bit(),
        nth: 1,
        repeat: 1,
        ..FaultPlan::NONE
    });
    let full = chunk(TARGET, 1);
    assert!(
        backend
            .write(
                "region",
                &[(TARGET, BackendRecord::Chunk(&full, tables(), None))]
            )
            .is_err()
    );
    assert!(backend.storage_failure().is_some());
    assert!(backend.check_failure().is_err());
    vfs.set_faults(FaultPlan::NONE);
    assert!(
        backend
            .write(
                "region",
                &[(TARGET, BackendRecord::Chunk(&full, tables(), None))]
            )
            .is_err()
    );
}

fn leave_switch_journal(root: &Path, into: Format) {
    let mut step = 0usize;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = convert::convert_inner(
            root,
            into,
            &tables(),
            Options::default(),
            |_| {},
            |_| Ok(()),
            || {
                step += 1;
                if step == 2 {
                    panic!("stop after publishing switch journal");
                }
            },
        );
    }));
    assert!(result.is_err());
    let journal = match into {
        Format::Native => ".chunk-convert-to-native",
        Format::Anvil => ".chunk-convert-to-anvil",
    };
    assert!(root.join(journal).is_dir());
}

#[test]
fn opposite_direction_does_not_replay_a_dimension_journal() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fixture(root);
    run(root, Format::Native);
    leave_switch_journal(root, Format::Anvil);
    failure(root, Format::Native, "re-run with --into anvil");
    assert!(root.join(STORE_DIR).is_dir());
    assert!(!root.join(FULL_FILE).exists());
    assert!(matches!(run(root, Format::Anvil), Outcome::Recovered));
}

#[test]
fn conversion_refuses_pending_prune_recovery() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fixture(root);
    let staging = root.join(horizon_world::world_storage::PRUNE_STAGING);
    fs::create_dir(&staging).unwrap();
    failure(root, Format::Native, "finish pending chunk-prune recovery");
    assert!(root.join(FULL_FILE).is_file());
    assert!(staging.is_dir());
    assert!(!root.join(STORE_DIR).exists());
}

#[cfg(unix)]
#[test]
fn factory_recovery_refuses_world_with_sibling_symlink() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path().join("world");
    let overworld = world.join("dimensions/minecraft/overworld");
    let target = directory.path().join("outside");
    fs::create_dir_all(&target).unwrap();
    fixture(&overworld);
    leave_switch_journal(&overworld, Format::Native);
    std::os::unix::fs::symlink(&target, world.join("dimensions/pack")).unwrap();
    let error = factory()(&world, &overworld, SHAPE)
        .err()
        .expect("factory recovery should refuse a world with a sibling symlink");
    assert!(error.to_string().contains("symbolic link"), "{error}");
    assert!(overworld.join(".chunk-convert-to-native").is_dir());
    assert!(!overworld.join(STORE_DIR).exists());
}

#[test]
fn latched_native_world_skips_switch_recovery_on_dimension_open() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    let overworld = world.join("dimensions/minecraft/overworld");
    let extra = world.join("dimensions/pack/extra");
    let pending = world.join("dimensions/pack/pending");
    fixture(&overworld);
    fixture(&extra);
    fixture(&pending);
    drop(SessionLock::acquire(world).unwrap());
    run(&overworld, Format::Native);
    run(&extra, Format::Native);
    leave_switch_journal(&pending, Format::Native);
    save::Level::default().write_new_native(world).unwrap();

    let open = factory();
    let overworld_backend = open(world, &overworld, SHAPE).unwrap().unwrap();
    overworld_backend.fail_read("region", TARGET.0, TARGET.1, &"injected read error");

    let disabled_pending = open(world, &pending, SHAPE).unwrap().unwrap();
    assert!(disabled_pending.storage_failure().is_some());
    assert!(pending.join(".chunk-convert-to-native").is_dir());
    assert!(!pending.join(STORE_DIR).exists());

    // Keep the latch alive through a DisabledDimension after dropping the live backend.
    let disabled_extra = open(world, &extra, SHAPE).unwrap().unwrap();
    assert!(disabled_extra.storage_failure().is_some());
    drop(overworld_backend);
    drop(disabled_pending);

    let still_disabled = open(world, &pending, SHAPE).unwrap().unwrap();
    assert!(still_disabled.storage_failure().is_some());
    assert!(pending.join(".chunk-convert-to-native").is_dir());
    assert!(!pending.join(STORE_DIR).exists());

    drop(still_disabled);
    drop(disabled_extra);
    let recovered = open(world, &pending, SHAPE).unwrap().unwrap();
    assert!(recovered.storage_failure().is_none());
    assert!(!pending.join(".chunk-convert-to-native").exists());
    assert!(pending.join(STORE_DIR).is_dir());
}

#[cfg(unix)]
#[test]
fn anvil_factory_refuses_symlinked_journals_and_stores_without_mutating_targets() {
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir().unwrap();
    let world = directory.path().join("anvil");
    let outside = directory.path().join("outside");
    let to_native = outside.join("to_native");
    let to_anvil = outside.join("to_anvil");
    let native_only = outside.join("native_only");
    let plain_anvil = outside.join("plain_anvil");
    fixture(&to_native);
    fixture(&to_anvil);
    fixture(&native_only);
    fixture(&plain_anvil);
    leave_switch_journal(&to_native, Format::Native);
    run(&to_anvil, Format::Native);
    leave_switch_journal(&to_anvil, Format::Anvil);
    run(&native_only, Format::Native);

    let dimensions = world.join("dimensions");
    fs::create_dir_all(dimensions.join("mod")).unwrap();
    symlink(&outside, dimensions.join("linked_parent")).unwrap();
    symlink(&to_native, dimensions.join("mod/to_native")).unwrap();
    symlink(&to_anvil, dimensions.join("mod/to_anvil")).unwrap();
    symlink(&native_only, dimensions.join("mod/native_only")).unwrap();
    symlink(&plain_anvil, dimensions.join("mod/plain_anvil")).unwrap();

    let open = factory();
    for path in [
        dimensions.join("mod/to_native"),
        dimensions.join("linked_parent/to_native"),
    ] {
        let error = open(&world, &path, SHAPE).err().expect("refused");
        assert!(error.to_string().contains("symlink"), "{error}");
        assert!(to_native.join(".chunk-convert-to-native").is_dir());
        assert!(!to_native.join(STORE_DIR).exists());
    }
    for path in [
        dimensions.join("mod/to_anvil"),
        dimensions.join("linked_parent/to_anvil"),
    ] {
        let error = open(&world, &path, SHAPE).err().expect("refused");
        assert!(error.to_string().contains("symlink"), "{error}");
        assert!(to_anvil.join(".chunk-convert-to-anvil").is_dir());
        assert!(to_anvil.join(STORE_DIR).is_dir());
        assert!(!to_anvil.join("region").exists());
    }
    for path in [
        dimensions.join("mod/native_only"),
        dimensions.join("linked_parent/native_only"),
    ] {
        let error = open(&world, &path, SHAPE).err().expect("refused");
        assert!(error.to_string().contains("symlink"), "{error}");
    }
    for path in [
        dimensions.join("mod/plain_anvil"),
        dimensions.join("linked_parent/plain_anvil"),
    ] {
        assert!(open(&world, &path, SHAPE).unwrap().is_none());
    }
}

#[test]
fn anvil_factory_refuses_recovery_for_open_latched_or_newly_converting_world() {
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path();
    let overworld = world.join("dimensions/minecraft/overworld");
    let extra = world.join("dimensions/pack/extra");
    let pending = world.join("dimensions/pack/pending");
    fixture(&overworld);
    fixture(&extra);
    fixture(&pending);
    drop(SessionLock::acquire(world).unwrap());
    run(&overworld, Format::Native);
    run(&extra, Format::Native);
    leave_switch_journal(&pending, Format::Native);
    save::Level::default().write_new_native(world).unwrap();

    let open = factory();
    let overworld_backend = open(world, &overworld, SHAPE).unwrap().unwrap();
    let level_backup = world.join("level.horizon.dat.saved");
    fs::rename(world.join(save::NATIVE_LEVEL), &level_backup).unwrap();

    // Another dimension of the world is still open.
    let error = open(world, &pending, SHAPE).err().expect("refused");
    assert!(error.to_string().contains("open"), "{error}");
    assert!(pending.join(".chunk-convert-to-native").is_dir());
    assert!(!pending.join(STORE_DIR).exists());

    // Latch the world, keep only a DisabledDimension alive, and drop the live backend.
    fs::rename(&level_backup, world.join(save::NATIVE_LEVEL)).unwrap();
    overworld_backend.fail_read("region", TARGET.0, TARGET.1, &"injected read error");
    let disabled = open(world, &extra, SHAPE).unwrap().unwrap();
    assert!(disabled.storage_failure().is_some());
    drop(overworld_backend);
    fs::rename(world.join(save::NATIVE_LEVEL), &level_backup).unwrap();

    let error = open(world, &pending, SHAPE).err().expect("refused");
    assert!(error.to_string().contains("latched"), "{error}");
    assert!(pending.join(".chunk-convert-to-native").is_dir());
    assert!(!pending.join(STORE_DIR).exists());
    drop(disabled);

    // Waiting on a closing entry must re-check for a conversion started on the world meanwhile.
    let canonical_world = fs::canonicalize(world).unwrap();
    let canonical_pending = fs::canonicalize(&pending).unwrap();
    let canonical_extra = fs::canonicalize(&extra).unwrap();
    let before = factory::insert_closing_entry(&canonical_world, &canonical_pending);
    let world_path = world.to_path_buf();
    let pending_path = pending.clone();
    let waiter = std::thread::spawn(move || {
        factory()(&world_path, &pending_path, SHAPE)
            .map(|_| ())
            .map_err(|error| error.to_string())
    });
    factory::wait_for_close_waiter(before);
    let conversion = factory::finish_closing_and_start_conversion(
        &canonical_pending,
        &canonical_world,
        &canonical_extra,
    );
    let error = waiter.join().unwrap().unwrap_err();
    assert!(error.contains("being converted"), "{error}");
    assert!(pending.join(".chunk-convert-to-native").is_dir());
    assert!(!pending.join(STORE_DIR).exists());
    drop(conversion);

    // Once closed and not converting, the Anvil branch recovers and refuses the native store.
    let error = open(world, &pending, SHAPE).err().expect("refused");
    assert!(
        error.to_string().contains("no native world metadata"),
        "{error}"
    );
    assert!(!pending.join(".chunk-convert-to-native").exists());
    assert!(pending.join(STORE_DIR).is_dir());
}

#[test]
fn refuses_native_short_pre_flattening_blocks_array() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let backend = open_native_store(&root.join(STORE_DIR)).unwrap();
    let section = Tag::compound([
        ("Y", Tag::Byte(0)),
        ("Blocks", Tag::ByteArray(vec![1; 16])),
        ("Data", Tag::ByteArray(vec![0; 2048])),
    ]);
    let legacy = tag([
        ("DataVersion", Tag::Int(1343)),
        (
            "Level",
            Tag::compound([
                ("xPos", Tag::Int(TARGET.0)),
                ("zPos", Tag::Int(TARGET.1)),
                ("TerrainPopulated", Tag::Byte(1)),
                ("Sections", Tag::List(vec![section])),
            ]),
        ),
    ]);
    backend
        .write("region", &[(TARGET, BackendRecord::Tag(&legacy))])
        .unwrap();
    drop(backend);

    failure(root, Format::Anvil, "invalid pre-flattening Blocks array");
    assert!(root.join(STORE_DIR).is_dir());
    assert!(!root.join("region").exists());
}

#[test]
fn legacy_byte_array_biome_ids_at_or_above_128_are_accepted() {
    // Biome ID 129 (sunflower_plains): Tag::ByteArray stores raw unsigned u8 bytes.
    let biomes = Tag::ByteArray(vec![129u8; 256]);
    crate::convert::check_legacy_biomes(&biomes, 1343, "minecraft:overworld").unwrap();
}

#[test]
fn custom_entity_data_survives_native_and_anvil_conversion_in_both_directions() {
    use horizon_client_lib::entity_nbt::EntityData;
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let payload = horizon_core::nbt::parse_saved_snbt(r#"{q:1,"\uD800":5,a:2,q:3,"\uFFFD":6}"#)
        .unwrap()
        .0;
    let entity = tag([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("Position", Tag::IntArray(vec![ENTITY.0, ENTITY.1])),
        (
            "Entities",
            Tag::List(vec![Tag::compound([
                ("id", Tag::String("minecraft:pig".into())),
                ("UUID", Tag::IntArray(vec![1, 2, 3, 4])),
                ("data", payload.value().clone()),
            ])]),
        ),
    ]);
    let mut data = EntityData::default();
    data.insert(Some([1, 2, 3, 4]), Arc::new(payload));
    let backend = open_native_store(&root.join(STORE_DIR)).unwrap();
    backend
        .write_entity_batch(
            &[(ENTITY, BackendRecord::Tag(&entity))],
            &[(ENTITY, data)].into(),
            &mut |_, err| panic!("{err}"),
        )
        .unwrap();
    drop(backend);
    let export = |root: &Path| {
        run(root, Format::Anvil);
        let chunk = RegionFile::open(root.join(ENTITY_FILE))
            .unwrap()
            .read(ChunkPos::new(ENTITY.0, ENTITY.1))
            .unwrap()
            .unwrap();
        let bytes = chunk
            .compression
            .decode(&chunk.compressed, Limits::saved().max_bytes)
            .unwrap();
        let expected = b"\x0a\0\x04data\x03\0\x03\xed\xa0\x80\0\0\0\x05\
            \x03\0\x01q\0\0\0\x03\x03\0\x01a\0\0\0\x02\
            \x03\0\x03\xef\xbf\xbd\0\0\0\x06\0";
        assert!(bytes.windows(expected.len()).any(|w| w == expected));
    };
    export(root);

    // Reimport just the resulting region in a fresh world. Its export
    // must not reuse the backup created by the original export.
    let second = tempfile::tempdir().unwrap();
    let next = second.path();
    fs::create_dir(next.join("entities")).unwrap();
    fs::copy(root.join(ENTITY_FILE), next.join(ENTITY_FILE)).unwrap();
    run(next, Format::Native);
    export(next);
}
