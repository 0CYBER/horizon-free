use super::*;
use horizon_assets::resource_source::ResourceRoot;
use horizon_client_lib::{
    assets::{Assets, Properties},
    biome::Biomes,
    block_entities::BlockEntities,
    chunk::{
        BIOME_STRATEGY, BLOCK_BIOME_STRATEGY, Chunk, ChunkExtras, LevelShape, Light, NibbleRows,
        SavedProto,
    },
    containers::BlockEntity,
    items::ItemStack,
    save::{self, BackendChunk, BackendContext, SaveTables},
};
use horizon_core::{
    nbt::{Compound, Tag},
    paletted::PalettedContainer,
    position::BlockPos,
    ticks::{SavedTick, TickPriority, TickTypeId},
};
use horizon_world::{
    fluid::FluidKind,
    registry::{BlockRegistry, BlockStateId},
};
use std::{
    collections::HashMap,
    fs,
    sync::{Arc, OnceLock},
};

mod delta;
mod remap;

fn assets(extra: &str) -> Assets {
    let facts = format!(
        r#"{{"states":[
            ["minecraft:air",true,false,"",{{"id":"minecraft:air"}}],
            ["minecraft:stone",false,false,"",{{"id":"minecraft:stone"}}],
            ["minecraft:chest",false,false,"",{{"id":"minecraft:chest"}}],
            ["{extra}",false,false,"",{{"id":"{extra}","properties":{{"powered":"true"}}}}]
        ],"defaults":{{"minecraft:air":0,"minecraft:stone":1,"minecraft:chest":2,"{extra}":3}}}}"#
    );
    let (registry, _) = BlockRegistry::from_facts_json_bytes(facts.as_bytes()).unwrap();
    Assets {
        registry: Box::leak(Box::new(registry)),
        properties: Properties::for_tests(&[
            (true, false, false, false),
            (false, false, true, true),
            (false, false, true, true),
            (false, false, true, true),
        ]),
        material_states: [BlockStateId(0); 6],
        blocks_fluid_flow: Default::default(),
    }
}

fn load_biomes(other: &str) -> Biomes {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data/minecraft/worldgen/biome");
    fs::create_dir_all(&path).unwrap();
    for name in ["plains", other] {
        fs::write(path.join(format!("{name}.json")), "{}").unwrap();
    }
    Biomes::load_for_server(&ResourceRoot::directory(dir.path().to_path_buf())).unwrap()
}

pub(super) fn context() -> BackendContext<'static> {
    static REGISTRY: OnceLock<Assets> = OnceLock::new();
    static BIOMES: OnceLock<Biomes> = OnceLock::new();
    static TABLES: OnceLock<SaveTables> = OnceLock::new();
    let assets = REGISTRY.get_or_init(|| assets("minecraft:lever"));
    BackendContext {
        registry: assets.registry,
        biomes: BIOMES.get_or_init(|| load_biomes("desert")),
        tables: Some(TABLES.get_or_init(|| SaveTables::new(assets))),
        shape: LevelShape::OVERWORLD,
    }
}

fn empty() -> Chunk {
    Chunk::with_layout(3, -2, context().shape.column())
}

fn export(chunk: &Chunk) -> NamedTag {
    let ctx = context();
    save::encode_with(chunk, ctx.registry, ctx.biomes, ctx.tables, ctx.shape)
}

fn nbt_bytes(tag: &NamedTag) -> Vec<u8> {
    nbt::write_named(tag, Limits::saved()).unwrap()
}

fn full(codec: &ChunkCodec, record: &[u8]) -> Chunk {
    match codec.decode_chunk(record, &context()).unwrap() {
        BackendChunk::Chunk(chunk) => *chunk,
        BackendChunk::Tag(_) => panic!("expected a native chunk"),
    }
}

fn chest_chunk() -> Chunk {
    let ctx = context();
    let mut chunk = empty();
    Arc::make_mut(&mut chunk.sections[0]).blocks.set(0, 2);
    let mut root = export(&chunk);
    *root.tag.get_mut("block_entities").unwrap() =
        Tag::List(vec![Tag::Compound(Compound::from([
            ("id".into(), Tag::String("minecraft:chest".into())),
            ("x".into(), Tag::Int(chunk.x * 16)),
            ("y".into(), Tag::Int(ctx.shape.min_y)),
            ("z".into(), Tag::Int(chunk.z * 16)),
        ]))]);
    let mut chunk = save::decode_with(
        &root,
        ctx.registry,
        ctx.biomes,
        ctx.tables,
        ctx.shape.column(),
    )
    .unwrap();
    assert_eq!(chunk.block_entities.len(), 1);
    let extras = Arc::make_mut(
        chunk
            .saved
            .get_or_insert_with(|| Arc::new(ChunkExtras::default())),
    );
    extras.block_ticks.push(SavedTick {
        kind: TickTypeId(1),
        pos: BlockPos::new(49, ctx.shape.min_y, -31),
        delay: 17,
        priority: TickPriority::VeryHigh,
    });
    extras.fluid_ticks.push(SavedTick {
        kind: TickTypeId(FluidKind::FlowingWater.tick_id()),
        pos: BlockPos::new(50, ctx.shape.max_y() - 1, -32),
        delay: -4,
        priority: TickPriority::Low,
    });
    chunk
}

#[test]
fn native_round_trip_keeps_vanilla_export() {
    let reader = ChunkCodec::new(Codec::None);
    assert_eq!(Codec::default(), Codec::Zstd { level: 1 });
    for (compressor, format) in [
        (Codec::None, 0x40),
        (Codec::Lz4, 0x41),
        (Codec::default(), 0x42),
        (Codec::Zstd { level: 3 }, 0x42),
    ] {
        let writer = ChunkCodec::new(compressor);
        for lit in [false, true] {
            let mut chunk = chest_chunk();
            chunk.lit = lit;
            chunk.light_loaded = lit;
            let top = chunk.sections.len() - 1;
            Arc::make_mut(&mut chunk.sections[top]).blocks.set(4095, 3);
            let section = Arc::make_mut(&mut chunk.sections[4]);
            section.blocks =
                horizon_core::paletted::PalettedContainer::new(section.blocks.strategy(), 1);
            let plains = u32::from(context().biomes.id("minecraft:plains"));
            let desert = u32::from(context().biomes.id("minecraft:desert"));
            section.biomes = PalettedContainer::new(BLOCK_BIOME_STRATEGY, plains);
            section.biomes.set(4095, desert);
            Arc::make_mut(&mut chunk.sections[0]).light = Light::Uniform(0x4a);
            Arc::make_mut(&mut chunk.sections[1]).light =
                Light::Sky(NibbleRows::from_layer(&[0x39; 2048]), 6);
            Arc::make_mut(&mut chunk.sections[2]).light =
                Light::Block(NibbleRows::from_layer(&[0xb4; 2048]), 8);
            Arc::make_mut(&mut chunk.sections[top]).light =
                Light::full(&std::array::from_fn(|index| index as u8));
            let encoded = writer.encode_chunk(&chunk, None, &context()).unwrap();
            assert_eq!(encoded[0], format);
            let rest = read_tag(&encoded).unwrap();
            assert_eq!(rest.tag.get("sections"), Some(&Tag::List(Vec::new())));
            for field in ["Heightmaps", "block_ticks", "fluid_ticks"] {
                assert!(rest.tag.get(field).is_none(), "unexpected {field}");
            }
            let decoded = full(&reader, &encoded);
            assert_eq!(decoded.sections[4].biomes.get(4094), plains);
            assert_eq!(decoded.sections[4].biomes.get(4095), desert);
            assert_eq!(decoded.light_loaded, lit);
            if lit {
                for (before, after) in chunk.sections.iter().zip(&decoded.sections) {
                    assert_eq!(
                        std::mem::discriminant(&before.light),
                        std::mem::discriminant(&after.light)
                    );
                    assert!(
                        (0..4096).all(|index| before.light.get(index) == after.light.get(index))
                    );
                }
            }
            let expected = export(&chunk);
            for field in ["block_ticks", "fluid_ticks", "block_entities"] {
                assert!(
                    matches!(expected.tag.get(field), Some(Tag::List(entries)) if entries.len() == 1),
                    "fixture lacks {field}"
                );
            }
            let actual = export(&decoded);
            assert!(
                nbt_bytes(&expected) == nbt_bytes(&actual),
                "NBT differs for {compressor:?}, lit={lit}"
            );
        }
    }
}

#[test]
fn repeated_saves_keep_revised_block_entity_nbt() {
    let mut chunk = chest_chunk();
    let (pos, entity) = chunk.block_entities.pop().unwrap();
    let mut store = BlockEntities::default();
    store.insert(pos, entity);
    let chunk = Arc::new(chunk);
    let names = HashMap::new();
    let original = save::chunks_with_revised_block_entities([&chunk], &store, &names)
        .pop()
        .unwrap();
    let writer = ChunkCodec::new(Codec::None);
    let expected = nbt_bytes(&export(&original));
    for _ in 0..3 {
        let record = writer.encode_chunk(&original, None, &context()).unwrap();
        assert_eq!(nbt_bytes(&export(&full(&writer, &record))), expected);
    }
    let BlockEntity::Chest(items) = store.get_mut(&pos).unwrap() else {
        panic!("fixture lacks a chest");
    };
    items[0] = Some(ItemStack {
        stack_id: Default::default(),
        item: "minecraft:stone".into(),
        count: 5,
        damage: 0,
        extra: None,
    });
    let updated = save::chunks_with_revised_block_entities([&chunk], &store, &names)
        .pop()
        .unwrap();
    let changed = nbt_bytes(&export(&updated));
    assert_ne!(changed, expected);
    let record = writer.encode_chunk(&updated, None, &context()).unwrap();
    assert_eq!(nbt_bytes(&export(&full(&writer, &record))), changed);
}

#[test]
fn only_entity_frames_write_entity_fields_in_java_order() {
    let tag = NamedTag {
        name: "".into(),
        tag: Tag::compound([(
            "Entities",
            Tag::List(vec![Tag::compound([
                ("id", Tag::String("minecraft:pig".into())),
                ("Rotation", Tag::List(vec![])),
            ])]),
        )]),
    };
    let frame = encode_entity_tag(&tag, Codec::None).unwrap();
    let expected = b"\x0a\0\0\x09\0\x08Entities\x0a\0\0\0\x01\
        \x08\0\x02id\0\x0dminecraft:pig\
        \x09\0\x08Rotation\0\0\0\0\0\0\0";
    assert_eq!(&checked_frame(&frame).unwrap()[1..], expected);
    let generic = encode_tag(&tag, Codec::None).unwrap();
    assert_ne!(frame, generic);
    assert_eq!(read_tag(&frame).unwrap(), tag);
    assert_eq!(read_tag(&generic).unwrap(), tag);
}

#[test]
fn proto_nbt_round_trips() {
    let ctx = context();
    let tag = save::encode_proto(
        &SavedProto {
            column: empty(),
            decorated: true,
            block_entities: Vec::new(),
            entities: Vec::new(),
            noise_biomes: None,
            retrogen: None,
            terrain_pending: false,
            item_registry: None,
        },
        ctx.registry,
        ctx.biomes,
        ctx.tables,
        ctx.shape,
    );
    let codec = ChunkCodec::new(Codec::Lz4);
    let expected = nbt_bytes(&tag);
    let records =
        [Codec::None, Codec::Lz4, Codec::default()].map(|codec| encode_tag(&tag, codec).unwrap());
    assert_eq!(
        records.each_ref().map(|record| record[0]),
        [0x23, 0x22, 0x20]
    );
    for record in records {
        let BackendChunk::Tag(decoded) = codec.decode_chunk(&record, &context()).unwrap() else {
            panic!("proto chunk was returned as a full chunk");
        };
        assert_eq!(nbt_bytes(&decoded), expected);
        assert_eq!(nbt_bytes(&read_tag(&record).unwrap()), expected);
        assert!(
            save::decode_proto(
                &decoded,
                ctx.registry,
                ctx.biomes,
                ctx.tables,
                ctx.shape.column()
            )
            .is_some()
        );
    }
}

#[test]
fn uncompressed_nbt_rejects_bit_flip_in_body() {
    let tag = NamedTag {
        name: "".into(),
        tag: Tag::Byte(42),
    };
    let mut record = encode_tag(&tag, Codec::None).unwrap();
    let value_offset = nbt_bytes(&tag).len();
    record[value_offset] ^= 1;
    assert_eq!(
        read_tag(&record).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

const C_ZSTD_EMPTY_NBT: [u8; 18] = [
    0x20, 0x28, 0xb5, 0x2f, 0xfd, 0x24, 0x04, 0x21, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0xa6, 0xb2,
    0x74, 0x25,
];

fn with_checksum(mut record: Vec<u8>) -> Vec<u8> {
    record.extend(xxh3_64(&record).to_le_bytes());
    record
}

#[test]
fn reads_c_zstd_frame() {
    assert_eq!(
        nbt_bytes(&read_tag(&with_checksum(C_ZSTD_EMPTY_NBT.to_vec())).unwrap()),
        [10, 0, 0, 0]
    );
}

/// A chunk Anvil holds far past 32 MiB unpacked is one the native store holds too.
#[test]
fn a_record_past_64_mib_is_written_and_read() {
    let tag = horizon_core::nbt::NamedTag {
        name: Default::default(),
        tag: Tag::compound([("data", Tag::ByteArray(vec![0; 70 << 20]))]),
    };
    let record = encode_tag(&tag, Codec::default()).unwrap();
    assert!(read_tag(&record).unwrap() == tag);
}

#[test]
fn zstd_content_size_over_limit_is_rejected() {
    let size = (MAX_BYTES as u32 + 1).to_le_bytes();
    let mut record = vec![0x20, 0x28, 0xb5, 0x2f, 0xfd, 0xa0];
    record.extend(size);
    record.extend([1, 0, 0]);
    let err = read_tag(&with_checksum(record)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert_eq!(
        err.get_ref()
            .and_then(|err| err.downcast_ref::<zrip::DecompressError>()),
        Some(&zrip::DecompressError::OutputTooSmall),
    );
}

#[test]
fn truncated_compressed_frames_are_rejected() {
    let tag = read_tag(&with_checksum(C_ZSTD_EMPTY_NBT.to_vec())).unwrap();
    for (compressor, native_format, nbt_format, frame_start) in [
        (Codec::default(), NATIVE_ZSTD, NBT_ZSTD, 1),
        (Codec::Lz4, NATIVE_LZ4, NBT_LZ4, 5),
    ] {
        let codec = ChunkCodec::new(compressor);
        let native = codec.encode_chunk(&empty(), None, &context()).unwrap();
        let nbt = encode_tag(&tag, compressor).unwrap();
        for (format, record) in [(native_format, native), (nbt_format, nbt)] {
            let frame_end = record.len() - size_of::<u64>();
            assert!(frame_end > frame_start);
            assert_eq!(record[0], format);
            for end in frame_start..frame_end {
                let frame_len = end - frame_start;
                let truncated = with_checksum(record[..end].to_vec());
                assert_eq!(checked_frame(&truncated).unwrap(), &record[..end]);
                let Err(err) = codec.decode_chunk(&truncated, &context()) else {
                    panic!("format {format:#04x} accepted frame prefix of length {frame_len}");
                };
                if matches!(compressor, Codec::Zstd { .. }) && frame_len >= size_of::<u32>() {
                    assert!(
                        err.get_ref()
                            .is_some_and(|source| source.is::<zrip::DecompressError>()),
                        "format {format:#04x}, frame prefix length {frame_len}: {err}"
                    );
                }
            }
        }
    }
}

#[test]
fn malformed_zstd_frames_are_rejected() {
    let mut damaged = C_ZSTD_EMPTY_NBT.to_vec();
    *damaged.last_mut().unwrap() ^= 0x01;
    let err = read_tag(&with_checksum(damaged)).unwrap_err();
    assert!(matches!(
        err.get_ref()
            .and_then(|err| err.downcast_ref::<zrip::DecompressError>()),
        Some(zrip::DecompressError::ChecksumMismatch { .. }),
    ));
    let mut wrong_size = C_ZSTD_EMPTY_NBT;
    wrong_size[6] = 5;
    assert!(read_tag(&with_checksum(wrong_size.to_vec())).is_err());

    let mut concatenated = C_ZSTD_EMPTY_NBT.to_vec();
    concatenated.extend(zrip::compress(&[], 1).unwrap());
    assert!(read_tag(&with_checksum(concatenated)).is_err());
}

#[test]
fn native_sections_keep_padding_outside_the_nether_build_height() {
    let shape = LevelShape::NETHER;
    let codec = ChunkCodec::new(Codec::None);
    let ctx = BackendContext { shape, ..context() };
    let column = shape.column();
    let mut chunk = Chunk::with_layout(-1, 2, column);
    let top = column.sections() - 1;
    Arc::make_mut(&mut chunk.sections[0]).blocks.set(0, 1);
    Arc::make_mut(&mut chunk.sections[top]).blocks.set(4095, 3);
    let record = codec.encode_chunk(&chunk, None, &ctx).unwrap();
    let decoded = codec.decode_with_delta(&record, None, &ctx).unwrap();
    assert_eq!(decoded.min_y(), column.min_y());
    assert_eq!(decoded.sections[0].blocks.get(0), 1);
    assert_eq!(decoded.sections[top].blocks.get(4095), 3);
}

fn assert_error(codec: &ChunkCodec, record: &[u8], wanted: &str) {
    assert_context_error(codec, record, &context(), wanted);
}

fn assert_context_error(codec: &ChunkCodec, record: &[u8], ctx: &BackendContext<'_>, wanted: &str) {
    let Err(err) = codec.decode_chunk(record, ctx) else {
        panic!("accepted {wanted}")
    };
    assert!(
        err.to_string().contains(wanted),
        "expected {wanted}, got {err}"
    );
}

fn signed(record: &mut Vec<u8>) {
    record.truncate(record.len() - 8);
    record.extend(xxh3_64(record).to_le_bytes());
}

#[test]
fn different_block_state_table_rejected() {
    let codec = ChunkCodec::new(Codec::None);
    let record = codec.encode_chunk(&empty(), None, &context()).unwrap();
    let alternate = assets("minecraft:oak_log");
    let different = BackendContext {
        registry: alternate.registry,
        tables: None,
        ..context()
    };
    assert_context_error(&codec, &record, &different, "block state table mismatch");
    let no_tables = BackendContext {
        tables: None,
        ..context()
    };
    assert!(codec.decode_chunk(&record, &no_tables).is_ok());
}

#[test]
fn different_biome_table_rejected() {
    let codec = ChunkCodec::new(Codec::None);
    let record = codec.encode_chunk(&empty(), None, &context()).unwrap();
    let other = load_biomes("swamp");
    let different = BackendContext {
        biomes: &other,
        ..context()
    };
    assert_context_error(&codec, &record, &different, "biome table mismatch");
}

#[test]
fn biome_placeholder_is_not_written_with_an_unrelated_id_table() {
    let biomes = load_biomes("jungle");
    let codec = ChunkCodec::new(Codec::None);
    let ctx = BackendContext {
        biomes: &biomes,
        ..context()
    };
    let mut chunk = empty();
    let missing = biomes.saved_id("test:missing_biome");
    Arc::make_mut(&mut chunk.sections[0])
        .biomes
        .set(0, u32::from(missing));
    assert!(codec.encode_chunk(&chunk, None, &ctx).is_err());
}

#[test]
fn native_save_recovers_after_replacing_the_last_missing_biome() {
    let biomes = load_biomes("savanna");
    let ctx = BackendContext {
        biomes: &biomes,
        ..context()
    };
    let codec = ChunkCodec::new(Codec::None);
    let plains = u32::from(biomes.id("minecraft:plains"));
    let savanna = u32::from(biomes.id("minecraft:savanna"));
    let missing = u32::from(biomes.saved_id("test:missing_biome"));
    let mut chunk = empty();
    let section = Arc::make_mut(&mut chunk.sections[0]);
    section.biomes = PalettedContainer::new(BIOME_STRATEGY, plains);
    section.biomes.set(0, missing);
    section.biomes.set(1, savanna);
    section.biomes.set(0, plains);

    let record = codec.encode_chunk(&chunk, None, &ctx).unwrap();
    let BackendChunk::Chunk(loaded) = codec.decode_chunk(&record, &ctx).unwrap() else {
        panic!("expected a native chunk");
    };
    for cell in 0..BIOME_STRATEGY.entries() {
        let expected = if cell == 1 { savanna } else { plains };
        assert_eq!(loaded.sections[0].biomes.get(cell), expected);
    }
}

#[test]
fn block_hash_covers_the_prototype_registry_body() {
    let strings = [
        "minecraft:air",
        "minecraft:stone",
        "minecraft:chest",
        "minecraft:lever",
        "powered",
        "true",
    ];
    let mut body = vec![4, 6];
    for text in strings {
        body.push(text.len() as u8);
        body.extend(text.as_bytes());
    }
    body.extend([0, 0, 1, 0, 2, 0, 3, 1, 4, 5]);
    assert_eq!(tables::blocks(context().registry), (4, xxh3_64(&body)));
}

#[test]
fn different_fluid_table_rejected() {
    let codec = ChunkCodec::new(Codec::None);
    let mut record = codec.encode_chunk(&empty(), None, &context()).unwrap();
    let names = FluidKind::ALL.map(FluidKind::name);
    let mut body = vec![names.len() as u8];
    for name in names.into_iter().rev() {
        body.push(name.len() as u8);
        body.extend(name.as_bytes());
    }
    record[46..54].copy_from_slice(&xxh3_64(&body).to_le_bytes());
    signed(&mut record);
    assert_error(&codec, &record, "fluid table mismatch");
}

#[test]
fn truncated_and_bit_flipped_native_records_rejected() {
    for compressor in [Codec::None, Codec::Lz4, Codec::default()] {
        let codec = ChunkCodec::new(compressor);
        let record = codec.encode_chunk(&empty(), None, &context()).unwrap();
        for end in 0..record.len() {
            assert!(
                codec.decode_chunk(&record[..end], &context()).is_err(),
                "accepted prefix of length {end}"
            );
        }
        let mut damaged = record.clone();
        for at in 0..record.len() {
            for bit in 0..8 {
                damaged[at] ^= 1 << bit;
                assert!(
                    codec.decode_chunk(&damaged, &context()).is_err(),
                    "accepted bad bit {bit} at {at}"
                );
                damaged[at] = record[at];
            }
        }
    }
}

#[test]
fn malformed_payloads_with_valid_checksum_rejected() {
    let codec = ChunkCodec::new(Codec::None);
    let record = codec.encode_chunk(&empty(), None, &context()).unwrap();
    let tail = u32::from_le_bytes(record[23..27].try_into().unwrap()) as usize + 1;
    for (at, value, wanted) in [
        (1, 0xff, "unsupported native chunk version"),
        (2, 0xff, "unknown native chunk flags"),
        (23, 0, "tick offset"),
        (29, 0xff, "section layout"),
        (56, 0x7f, "palette ID"),
        (tail, 0x7f, "tick"),
        (tail + 2, 0xff, "truncated"),
    ] {
        let mut damaged = record.clone();
        damaged[at] = value;
        signed(&mut damaged);
        assert_error(&codec, &damaged, wanted);
    }
    let nbt_lz4 = with_checksum(vec![NBT_LZ4, 0xff, 0xff, 0xff, 0xff, 0]);
    assert_error(&codec, &nbt_lz4, "LZ4 output exceeds the size limit");
}

#[test]
fn saved_nbt_past_the_default_caps_round_trips() {
    let mut deep = Tag::Int(7);
    for _ in 0..200 {
        deep = Tag::List(vec![deep]);
    }
    let tag = NamedTag {
        name: "".into(),
        tag: Tag::Compound(Compound::from([
            ("wide".into(), Tag::List(vec![Tag::Int(1); 1_100_000])),
            ("deep".into(), deep),
        ])),
    };
    let codec = ChunkCodec::new(Codec::None);
    let record = encode_tag(&tag, Codec::None).unwrap();
    let BackendChunk::Tag(decoded) = codec.decode_chunk(&record, &context()).unwrap() else {
        panic!("NBT record was returned as a full chunk");
    };
    assert_eq!(nbt_bytes(&decoded), nbt_bytes(&tag));
}

#[test]
fn ticks_outside_the_chunk_are_dropped() {
    let ctx = context();
    let mut chunk = chest_chunk();
    let expected = nbt_bytes(&export(&chunk));
    let extras = Arc::make_mut(chunk.saved.as_mut().unwrap());
    extras.block_ticks.push(SavedTick {
        kind: TickTypeId(1),
        pos: BlockPos::new(64, ctx.shape.min_y, -31),
        delay: 3,
        priority: TickPriority::Normal,
    });
    extras.fluid_ticks.push(SavedTick {
        kind: TickTypeId(FluidKind::FlowingWater.tick_id()),
        pos: BlockPos::new(50, ctx.shape.min_y, -33),
        delay: 2,
        priority: TickPriority::Normal,
    });
    let codec = ChunkCodec::new(Codec::None);
    let record = codec.encode_chunk(&chunk, None, &context()).unwrap();
    assert_eq!(nbt_bytes(&export(&full(&codec, &record))), expected);
}

fn record_with_rest_status(codec: &ChunkCodec, status: Tag) -> Vec<u8> {
    record_with_rest_field(codec, "status", status)
}

fn record_with_rest_field(codec: &ChunkCodec, name: &str, value: Tag) -> Vec<u8> {
    let record = codec.encode_chunk(&empty(), None, &context()).unwrap();
    let mut rest = read_tag(&record).unwrap();
    let old = nbt_bytes(&rest);
    let start = record.len() - 8 - old.len();
    assert_eq!(&record[start..record.len() - 8], old);
    let Tag::Compound(fields) = &mut rest.tag else {
        panic!("expected compound rest data");
    };
    fields.insert(name.into(), value);
    let new = nbt_bytes(&rest);
    let mut damaged = record[..start - 4].to_vec();
    damaged.extend((new.len() as u32).to_le_bytes());
    damaged.extend(new);
    with_checksum(damaged)
}

#[test]
fn strict_decode_refuses_inline_entities_in_native_rest() {
    let codec = ChunkCodec::new(Codec::None);
    let record = record_with_rest_field(
        &codec,
        "entities",
        Tag::List(vec![Tag::compound([(
            "id",
            Tag::String("minecraft:pig".into()),
        )])]),
    );
    let error = codec
        .decode_with_delta_strict(&record, None, &context())
        .err()
        .expect("strict export would discard inline entities");
    assert!(error.to_string().contains("legacy inline entities"));
    let empty = record_with_rest_field(&codec, "entities", Tag::List(vec![]));
    assert!(
        codec
            .decode_with_delta_strict(&empty, None, &context())
            .is_ok()
    );
}

#[test]
fn strict_decode_refuses_non_integer_last_update() {
    let codec = ChunkCodec::new(Codec::None);
    let bad = record_with_rest_field(&codec, "LastUpdate", Tag::String("bad".into()));
    let error = codec
        .decode_with_delta_strict(&bad, None, &context())
        .err()
        .expect("strict decode should reject non-integer LastUpdate");
    assert!(error.to_string().contains("LastUpdate"), "{error}");
    let good = record_with_rest_field(&codec, "LastUpdate", Tag::Long(42));
    assert!(
        codec
            .decode_with_delta_strict(&good, None, &context())
            .is_ok()
    );
}

#[test]
fn rest_nbt_that_is_not_a_full_chunk_rejected() {
    let codec = ChunkCodec::new(Codec::None);
    let record = record_with_rest_status(&codec, Tag::String("minecraft:features".into()));
    assert_error(&codec, &record, "not a full chunk");
}

#[test]
fn strict_decode_rejects_non_string_rest_status() {
    let codec = ChunkCodec::new(Codec::None);
    let record = record_with_rest_status(&codec, Tag::Int(1));
    let error = codec
        .decode_with_delta_strict(&record, None, &context())
        .err()
        .expect("strict decoding should reject a numeric Status");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("Status must be a string"));
}
