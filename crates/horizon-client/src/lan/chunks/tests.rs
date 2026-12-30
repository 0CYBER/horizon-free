use super::*;
use crate::chunk::{BIOME_STRATEGY, BLOCK_BIOME_STRATEGY, MIN_Y, SECTIONS};
use horizon_core::nbt::JavaString;
use horizon_protocol::packets::play;

#[test]
fn block_entity_blocks_are_recognised() {
    assert_eq!(
        block_entity_type("minecraft:oak_sign"),
        Some("minecraft:sign")
    );
    assert_eq!(
        block_entity_type("minecraft:oak_wall_hanging_sign"),
        Some("minecraft:hanging_sign")
    );
    assert_eq!(
        block_entity_type("minecraft:red_shulker_box"),
        Some("minecraft:shulker_box")
    );
    assert_eq!(block_entity_type("minecraft:stone"), None);
    // `PistonHeadBlock` is no `EntityBlock`, though its name ends like a mob head's.
    assert_eq!(block_entity_type("minecraft:piston_head"), None);
    assert_eq!(
        block_entity_type("minecraft:dragon_head"),
        Some("minecraft:skull")
    );
}

#[test]
fn block_entities_come_from_the_cached_section_in_scan_order() {
    let builtin = Builtin::parse(
        r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:chest": {"protocol_id": 1},
                "minecraft:sign": {"protocol_id": 7}}}}"#,
    )
    .unwrap();
    let states = [
        "minecraft:air",
        "minecraft:stone",
        "minecraft:chest",
        "minecraft:oak_sign",
    ]
    .map(|n| (Arc::<str>::from(n), false));
    let encoder = ChunkEncoder::new(states, &builtin, &[], &[]);
    let mut chunk = Chunk::empty(2, -3);
    for (x, y, z, state) in [(15, 3, 0, 2), (0, 3, 15, 3), (4, 3, 4, 1), (7, 40, 2, 2)] {
        chunk.set(x, MIN_Y + y, z, state);
    }
    // Every block of a section looked at, as the scan did before the cache.
    let scan = |chunk: &Chunk| {
        let mut found = Vec::new();
        for (i, s) in chunk.sections.iter().enumerate() {
            for y in 0..16 {
                for z in 0..16 {
                    for x in 0..16 {
                        let state = s.get(crate::chunk::index(x, y, z));
                        if let Some(kind) = encoder.entity_type(state) {
                            found.push((x, MIN_Y + i as i32 * 16 + y, z, kind));
                        }
                    }
                }
            }
        }
        // Then the order the packet gives them, as encode_blocks does.
        java_hash_order(&mut found, |e| {
            (chunk.x * 16 + e.0, e.1, chunk.z * 16 + e.2)
        });
        found
    };
    let sent = |chunk: &Chunk| {
        let packet = encoder.encode(chunk, &HashMap::new());
        let infos = packet.chunk.block_entities;
        infos
            .iter()
            .map(|e| {
                let xz = e.packed_xz as u8;
                (
                    i32::from(xz >> 4),
                    i32::from(e.y),
                    i32::from(xz & 15),
                    e.kind,
                )
            })
            .collect::<Vec<_>>()
    };
    let expected = scan(&chunk);
    assert_eq!(expected.len(), 3);
    assert_eq!(sent(&chunk), expected);
    // From the cache the second time, and after an edit.
    assert_eq!(sent(&chunk), expected);
    chunk.set(15, MIN_Y + 3, 0, 0);
    chunk.set(9, MIN_Y + 3, 9, 3);
    assert_eq!(sent(&chunk), scan(&chunk));
}

/// Shared types are resolved per state; undeclared and stale entities stay off the wire.

#[test]
fn shared_block_entity_types_supply_chunks_updates_and_detached_encoders() {
    use crate::block_entity_types::BlockEntityTypes;
    let builtin = Builtin::parse(
        r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:chest": {"protocol_id": 1},
                "minecraft:sign": {"protocol_id": 7},
                "test:machine": {"protocol_id": 49},
                "test:casing": {"protocol_id": 50}}}}"#,
    )
    .unwrap();
    let types = BlockEntityTypes::new(
        [
            ("test:press".into(), "test:machine".into()),
            ("test:mill".into(), "test:machine".into()),
        ]
        .into(),
        builtin
            .get("minecraft:block_entity_type")
            .unwrap()
            .names
            .clone(),
    );
    let states = [
        "minecraft:air",
        "test:press",
        "test:mill",
        "test:press",
        "test:casing",
    ]
    .map(|n| {
        (
            Arc::<str>::from(n),
            false,
            (n == "test:press").then_some(crate::blocks::SignForm {
                hanging: false,
                wall: false,
            }),
        )
    });
    let mut encoder = ChunkEncoder::with_types(states, &builtin, &[], &[], Some(&types));
    for state in [1, 2, 3] {
        assert_eq!(encoder.entity_type(state), Some(49));
    }
    assert_eq!(
        encoder.entity_type(4),
        None,
        "no implicit type=block fallback"
    );
    encoder.mod_update_tag = Some(|pos, _, entity| {
        let mut tag = Compound::new();
        tag.insert(
            "active".into(),
            entity.nbt.get(&JavaString::from("active"))?.clone(),
        );
        tag.insert("x".into(), Tag::Int(pos[0]));
        Some(tag)
    });
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(1, MIN_Y + 2, 3, 1);
    chunk.set(5, MIN_Y + 2, 5, 4);
    chunk.set(2, MIN_Y + 2, 3, 2);
    chunk.set(3, MIN_Y + 2, 3, 3);
    chunk.set(4, MIN_Y + 2, 3, 1); // declared, but no instance
    let mut machine = ModBlockEntity::new("test:machine".into(), Default::default());
    machine.nbt.insert("active".into(), Tag::Byte(1));
    machine.nbt.insert("recipe".into(), Tag::Int(7));
    let mut block_entities = HashMap::from([
        (
            (1, MIN_Y + 2, 3),
            BlockEntity::Mod(Box::new(machine.clone())),
        ),
        ((2, MIN_Y + 2, 3), BlockEntity::Mod(Box::new(machine))),
        (
            (3, MIN_Y + 2, 3),
            BlockEntity::Mod(Box::new(ModBlockEntity::new(
                "test:wrong".into(),
                Default::default(),
            ))),
        ),
    ]);
    assert!(!encoder.entity_matches(1, None));
    assert!(!encoder.entity_matches(3, block_entities.get(&(3, MIN_Y + 2, 3))));
    let infos = encoder.encode(&chunk, &block_entities).chunk.block_entities;
    assert_eq!(infos.len(), 2, "only the two matching entities are sent");
    for info in &infos {
        assert_eq!((info.kind, info.y), (49, (MIN_Y + 2) as i16));
        let mut expected = Compound::new();
        expected.insert("active".into(), Tag::Byte(1));
        expected.insert("x".into(), Tag::Int(i32::from(info.packed_xz as u8 >> 4)));
        assert_eq!(info.tag, Tag::Compound(expected));
    }
    // As does an encoder for saved chunks past the view distance (`lan::far`).
    let far = encoder.detached().encode(&chunk, &block_entities);
    assert_eq!(far.chunk.block_entities.len(), 2);
    for info in far.chunk.block_entities {
        let original = infos
            .iter()
            .find(|i| i.packed_xz == info.packed_xz)
            .unwrap();
        assert_eq!(info.tag, original.tag);
    }
    // The alternate property state of press uses the same type.
    block_entities.insert(
        (3, MIN_Y + 2, 3),
        block_entities[&(1, MIN_Y + 2, 3)].clone(),
    );
    let all = encoder.encode(&chunk, &block_entities).chunk.block_entities;
    assert_eq!(all.len(), 3);
    assert!(all.iter().all(|e| e.kind == 49));
    // An empty tag is not sent either (BlockEntityInfo.create).
    encoder.mod_update_tag = Some(|_, _, _| Some(Compound::new()));
    let infos = encoder.encode(&chunk, &block_entities).chunk.block_entities;
    assert_eq!(infos[0].tag, Tag::End);
    // Without the hook, nothing of it is sent.
    encoder.mod_update_tag = None;
    let infos = encoder.encode(&chunk, &block_entities).chunk.block_entities;
    assert_eq!(infos[0].tag, Tag::End);
}

/// A chunk leaves queued one-shot fields alone; a change's tag takes them, once.
#[test]
fn only_a_changes_tag_takes_queued_client_update_fields() {
    use crate::block_entity_types::BlockEntityTypes;
    let builtin = Builtin::parse(
        r#"{"minecraft:block_entity_type":{"entries":{"test:machine":{"protocol_id":49}}}}"#,
    )
    .unwrap();
    let types = BlockEntityTypes::new(
        [("test:machine".into(), "test:machine".into())].into(),
        builtin
            .get("minecraft:block_entity_type")
            .unwrap()
            .names
            .clone(),
    );
    let states = ["minecraft:air", "test:machine"].map(|n| (Arc::<str>::from(n), false, None));
    let mut encoder = ChunkEncoder::with_types(states, &builtin, &[], &[], Some(&types));
    encoder.mod_update_tag =
        Some(|_, _, entity| (!entity.nbt.is_empty()).then(|| entity.nbt.clone()));
    let mut chunk = Chunk::empty(0, 0);
    let pos = (1, MIN_Y + 2, 3);
    chunk.set(pos.0, pos.1, pos.2, 1);
    let progress = (JavaString::from("progress"), Tag::Int(7));
    let effect = (JavaString::from("effect"), Tag::Int(23));
    let machine = ModBlockEntity::new(
        "test:machine".into(),
        crate::containers::ModBlockEntityFields {
            nbt: Compound::from([progress.clone()]),
            ..Default::default()
        },
    );
    machine.set_client_update_fields(Compound::from([effect.clone()]));
    let entities = HashMap::from([(pos, BlockEntity::Mod(Box::new(machine)))]);
    let plain = Tag::Compound(Compound::from([progress.clone()]));
    for _ in 0..2 {
        let sent = encoder.encode(&chunk, &entities).chunk.block_entities;
        assert_eq!(sent[0].tag, plain);
    }
    assert_eq!(
        encoder.update_tag(pos, 0, &entities[&pos]),
        Some(plain.clone())
    );
    assert_eq!(
        encoder.change_tag(pos, 0, &entities[&pos]),
        Some(Tag::Compound(Compound::from([progress, effect.clone()])))
    );
    // Fields a client can't read (one byte past vanilla's 2 MiB network quota, or one tag past
    // the 262,144 it allows) are dropped: the change still sends the plain tag, nothing waits.
    let BlockEntity::Mod(queued) = &entities[&pos] else {
        unreachable!()
    };
    for unreadable in [
        Tag::ByteArray(vec![0; 2_097_153]),
        Tag::List(vec![Tag::Byte(0); 262_145]),
    ] {
        queued.set_client_update_fields(Compound::from([(JavaString::from("effect"), unreadable)]));
        assert_eq!(
            encoder.change_tag(pos, 0, &entities[&pos]),
            Some(plain.clone())
        );
        assert!(!queued.has_client_update_fields());
    }
    assert_eq!(encoder.change_tag(pos, 0, &entities[&pos]), Some(plain));
    // A block entity whose mod sends no tag still sends its fields, alone.
    let silent = ModBlockEntity::new("test:machine".into(), Default::default());
    silent.set_client_update_fields(Compound::from([effect.clone()]));
    let silent = BlockEntity::Mod(Box::new(silent));
    assert_eq!(
        encoder.change_tag(pos, 0, &silent),
        Some(Tag::Compound(Compound::from([effect])))
    );
    assert_eq!(encoder.change_tag(pos, 0, &silent), None);
}

/// A mod's sign is of vanilla's block entity type, as its block is on
/// `BlockEntityType.SIGN`'s list, and goes out with its text. Another mod
/// block's type stays its own, and a sign block entity on it stays out.
#[test]
fn a_mods_sign_goes_out_with_vanillas_type_and_its_text() {
    use crate::blocks::SignForm;

    let builtin = Builtin::parse(
        r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:sign": {"protocol_id": 7},
                "minecraft:hanging_sign": {"protocol_id": 8},
                "test:notice": {"protocol_id": 49},
                "test:lantern": {"protocol_id": 50},
                "test:casing": {"protocol_id": 51}}}}"#,
    )
    .unwrap();
    let states = [
        "minecraft:air",
        "test:notice",
        "test:lantern",
        "test:casing",
    ]
    .map(|n| (Arc::<str>::from(n), false));
    let states = states.map(|(name, fluid)| {
        let form = match &*name {
            "test:notice" => Some(SignForm {
                hanging: false,
                wall: false,
            }),
            "test:lantern" => Some(SignForm {
                hanging: true,
                wall: true,
            }),
            _ => None,
        };
        (name, fluid, form)
    });
    let encoder = ChunkEncoder::with_signs(states, &builtin, &[], &[]);
    let (notice, lantern, casing) = ((1, MIN_Y + 2, 3), (5, MIN_Y + 2, 5), (9, MIN_Y + 2, 9));
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(notice.0, notice.1, notice.2, 1);
    chunk.set(lantern.0, lantern.1, lantern.2, 2);
    chunk.set(casing.0, casing.1, casing.2, 3);
    let mut sign = crate::signs::SignData::default();
    sign.front.lines[0] = "Hello".into();
    let hanging = crate::signs::SignData {
        hanging: true,
        ..Default::default()
    };
    let block_entities = HashMap::from([
        (notice, BlockEntity::Sign(sign.clone())),
        (lantern, BlockEntity::Sign(hanging.clone())),
        (casing, BlockEntity::Sign(sign.clone())),
    ]);
    let infos = encoder.encode(&chunk, &block_entities).chunk.block_entities;
    let sent = |kind: i32| infos.iter().find(|i| i.kind == kind).map(|i| &i.tag);
    assert_eq!(sent(7), Some(&Tag::compound(sign.encode())));
    assert_eq!(sent(8), Some(&Tag::compound(hanging.encode())));
    assert_eq!(infos.len(), 2, "the casing is no sign: {infos:?}");
    // The same encoder supplies the type and fresh tag for incremental
    // BlockEntityData packets, even after the chunk's section was cached.
    sign.back.lines[0] = "Back".into();
    sign.front.color = 9;
    sign.back.glowing = true;
    sign.waxed = true;
    let entity = BlockEntity::Sign(sign);
    assert_eq!(encoder.entity_type(1), Some(7));
    assert_eq!(encoder.entity_type(2), Some(8));
    let tag = encoder.update_tag(notice, 1, &entity).unwrap();
    let mut nbt = match tag {
        Tag::Compound(fields) => fields,
        _ => panic!("sign update is not a compound"),
    };
    nbt.insert("id".into(), Tag::String("minecraft:sign".into()));
    for (axis, value) in ["x", "y", "z"]
        .into_iter()
        .zip([notice.0, notice.1, notice.2])
    {
        nbt.insert(axis.into(), Tag::Int(value));
    }
    let (_, loaded) = crate::save::decode_block_entity(&Tag::Compound(nbt)).unwrap();
    assert!(matches!((&loaded, &entity), (BlockEntity::Sign(a), BlockEntity::Sign(b)) if a == b));
    let changed = HashMap::from([(notice, entity)]);
    for encoder in [encoder.detached(), encoder] {
        let sent = encoder.encode(&chunk, &changed).chunk.block_entities;
        assert_eq!(
            sent.iter().find(|i| i.kind == 7).unwrap().tag,
            encoder.update_tag(notice, 1, &changed[&notice]).unwrap()
        );
    }
}

pub(super) fn encoder() -> ChunkEncoder {
    let states = ["minecraft:air", "minecraft:stone", "minecraft:water"]
        .map(|n| (Arc::<str>::from(n), n.ends_with("water")));
    ChunkEncoder::new(states, &Builtin::default(), &[], &[])
}

/// The bytes on the wire for a section, encoded afresh.
fn fresh(encoder: &ChunkEncoder, section: &Section) -> Vec<u8> {
    let mut w = horizon_protocol::buf::Writer::new();
    encoder.coder.section(section).0.write(&mut w);
    w.data
}

#[test]
fn provenance_pot_update_bytes_hide_outer_and_nested_stack_ids() {
    use crate::items::ItemStack;
    use horizon_core::provenance::{StackId, with_disk_codec};

    let encode = |outer, inner| {
        let mut item = ItemStack::new("minecraft:shulker_box", 1);
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        item.stack_id = outer;
        sword.stack_id = inner;
        item.data_mut().container.push((0, sword));
        let saved = with_disk_codec(|| crate::save::item_to_nbt(&item));
        let mut chunk = Chunk::empty(0, 0);
        Arc::make_mut(chunk.saved.get_or_insert_default())
            .block_entities
            .push(Tag::compound([
                ("id", Tag::String("minecraft:decorated_pot".into())),
                ("x", Tag::Int(0)),
                ("y", Tag::Int(64)),
                ("z", Tag::Int(0)),
                ("item", saved.clone()),
            ]));
        let tag = pot_tag(&chunk, (0, 64, 0)).unwrap();
        let bytes = horizon_core::nbt::write_network(&tag, Default::default()).unwrap();
        (saved, bytes)
    };
    let (plain, plain_bytes) = encode(StackId::NONE, StackId::NONE);
    let (tracked, tracked_bytes) = encode(StackId::new(5, 32), StackId::new(5, 33));
    assert_ne!(plain, tracked, "fixture actually stores both identities");
    assert_eq!(tracked_bytes, plain_bytes);
}

#[test]
fn provenance_chunk_packet_keeps_disk_ids_private() {
    use crate::items::ItemStack;
    use horizon_core::provenance::StackId;
    let states = ["minecraft:air", "minecraft:chest", "minecraft:oak_shelf"]
        .map(|name| (Arc::<str>::from(name), false));
    let builtin = Builtin::parse(
        r#"{"minecraft:block_entity_type":{"entries":{"minecraft:chest":{"protocol_id":1},"minecraft:shelf":{"protocol_id":2}}}}"#,
    ).unwrap();
    let mut encoder = ChunkEncoder::new(states, &builtin, &[], &[]);
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(0, 64, 0, 1);
    chunk.set(1, 64, 0, 2);
    let untracked = ItemStack::new("minecraft:netherite_sword", 1);
    let mut tracked = untracked.clone();
    tracked.stack_id = StackId::new(5, 32);
    let encode = |encoder: &mut ChunkEncoder, item: ItemStack| {
        let chest = BlockEntity::Chest(vec![Some(item.clone())]);
        let shelf = BlockEntity::Shelf(Box::new(crate::chunk::block_entity::Shelf {
            items: [Some(item), None, None],
            ..Default::default()
        }));
        let entities = HashMap::from([((0, 64, 0), chest), ((1, 64, 0), shelf)]);
        let sent = encoder.encode(&chunk, &entities).chunk.block_entities;
        assert!(
            !sent.is_empty(),
            "shelf stack must be transmitted by the chunk packet"
        );
        sent.into_iter()
            .map(|entity| entity.tag)
            .collect::<Vec<_>>()
    };
    let plain = encode(&mut encoder, untracked);
    let tracked = encode(&mut encoder, tracked);
    assert_eq!(tracked, plain);
    assert!(
        tracked
            .iter()
            .all(|tag| !format!("{tag:?}").contains("horizon:stack_id"))
    );
}

#[test]
fn uniform_and_mixed_biomes_keep_the_network_palette() {
    let names = ["minecraft:plains".to_owned(), "minecraft:desert".to_owned()];
    let encoder = ChunkEncoder::new(
        [(Arc::<str>::from("minecraft:air"), false)],
        &Builtin::default(),
        &names,
        &[names[1].clone(), names[0].clone()],
    );
    let mut section = Section {
        biomes: horizon_core::paletted::PalettedContainer::new(BLOCK_BIOME_STRATEGY, 0),
        ..Section::default()
    };
    assert_eq!(
        encoder.coder.biomes(&section),
        Paletted {
            bits: 0,
            palette: vec![1],
            data: Vec::new()
        }
    );
    let mut quart = Section::default();
    quart.biomes.set(63, 1);
    let mut expanded = [1; BLOCKS];
    for y in 12..16 {
        for z in 12..16 {
            expanded[y * 256 + z * 16 + 12..y * 256 + z * 16 + 16].fill(0);
        }
    }
    assert_eq!(
        encoder.coder.biomes(&quart),
        Paletted::from_values(&expanded, Strategy::BlockBiomes, 1)
    );
    section.biomes.set(13, 1);
    let mut expected = [1; BLOCKS];
    expected[13] = 0;
    assert_eq!(
        encoder.coder.biomes(&section),
        Paletted::from_values(&expected, Strategy::BlockBiomes, 1)
    );
    section.biomes.set(13, 0);
    assert_eq!(
        encoder.coder.biomes(&section),
        Paletted {
            bits: 0,
            palette: vec![1],
            data: Vec::new()
        }
    );
    // An index past the table (a placeholder for a saved biome the world lacks) is sent as
    // plains, network id 1 here, not as whichever biome sorts first.
    section.biomes = horizon_core::paletted::PalettedContainer::new(section.biomes.strategy(), 99);
    assert_eq!(
        encoder.coder.biomes(&section),
        Paletted {
            bits: 0,
            palette: vec![1],
            data: Vec::new()
        }
    );
}

#[test]
fn stored_biome_ids_give_the_network_palette_a_value_per_block_would() {
    let names: Vec<String> = ["plains", "desert", "forest", "taiga", "swamp", "beach"]
        .iter()
        .map(|n| format!("minecraft:{n}"))
        .collect();
    let encoder = ChunkEncoder::new(
        [(Arc::<str>::from("minecraft:air"), false)],
        &Builtin::default(),
        &names,
        &names,
    );
    // Quart and per-block sections of two to six biomes, one of them a stored index past the table.
    for (strategy, entries) in [(BLOCK_BIOME_STRATEGY, BLOCKS), (BIOME_STRATEGY, 64)] {
        for kinds in 2..=7u32 {
            let mut section = Section {
                biomes: horizon_core::paletted::PalettedContainer::new(strategy, 0),
                ..Section::default()
            };
            for i in 0..entries {
                section.biomes.set(i, ((i * 7 + i / 5) as u32) % kinds);
            }
            assert_eq!(
                encoder.coder.biomes(&section),
                encoder.coder.biomes_from_values(&section),
                "{entries} entries, {kinds} kinds"
            );
        }
    }
}

#[test]
fn sections_sent_from_their_stored_words_match_a_value_per_block() {
    let names: Vec<String> = ["plains", "desert", "forest", "taiga", "swamp", "beach"]
        .iter()
        .map(|n| format!("minecraft:{n}"))
        .collect();
    let builtin = Builtin::parse(
        r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:sign": {"protocol_id": 7}}}}"#,
    )
    .unwrap();
    // Air, a block entity's block, then plain blocks, every seventh a fluid.
    let states: Vec<(Arc<str>, bool)> = ["minecraft:air".into(), "minecraft:oak_sign".into()]
        .into_iter()
        .chain((2..600).map(|i| format!("minecraft:s{i}")))
        .enumerate()
        .map(|(i, n): (usize, String)| (n.into(), i % 7 == 3))
        .collect();
    let encoder = ChunkEncoder::new(states.iter().cloned(), &builtin, &names, &names);
    let global = crate::chunk::block_strategy().global_bits;
    let (mut blocks_sent_stored, mut biomes_sent_stored) = (0, 0);
    let mut check = |section: &Section, case: &str| {
        blocks_sent_stored += usize::from(encoder.coder.stored_blocks(&section.blocks).is_some());
        let net = |v: u32| v as i32;
        biomes_sent_stored +=
            usize::from(encoder.coder.stored_biomes(&section.biomes, net).is_some());
        let values: Vec<i32> = (0..BLOCKS).map(|i| section.blocks.get(i) as i32).collect();
        let solid = values.iter().filter(|&&v| v != 0).count();
        let wet = values.iter().filter(|&&v| states[v as usize].1).count();
        let (sent, entities) = encoder.coder.section(section);
        assert_eq!(
            sent.states,
            Paletted::from_values(&values, Strategy::Blocks, global),
            "{case}"
        );
        assert_eq!(
            (sent.non_empty, sent.fluids),
            (solid as i16, wet as i16),
            "{case}"
        );
        assert_eq!(
            entities.len(),
            values.iter().filter(|&&v| v == 1).count(),
            "{case}"
        );
        assert_eq!(
            sent.biomes,
            encoder.coder.biomes_from_values(section),
            "{case}"
        );
    };
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    // One value, every list width and the global palette: in runs whose ids are
    // first met in order, then with the first met last and the other way round.
    for kinds in [1u32, 2, 3, 9, 16, 17, 33, 65, 129, 256, 400] {
        let values: Vec<u32> = (0..BLOCKS)
            .map(|i| {
                let run = (i as u32 / 8) % kinds;
                let any = next(u64::from(kinds)) as u32;
                // Stored ids follow the order of these writes.
                if i < kinds as usize * 8 { run } else { any }
            })
            .map(|v| if v == 0 { 0 } else { v + 1 })
            .collect();
        for order in ["in order", "reversed", "rewritten"] {
            let mut section = Section::default();
            for i in 0..BLOCKS {
                let at = if order == "reversed" {
                    BLOCKS - 1 - i
                } else {
                    i
                };
                section.blocks.set(at, values[at]);
            }
            if order == "rewritten" {
                // Entries no block uses any more: the first id, then a last one.
                let gone = values[0];
                for i in (0..BLOCKS).filter(|&i| values[i] == gone) {
                    section.blocks.set(i, 599);
                }
                section.blocks.set(BLOCKS - 1, 598);
                section.blocks.set(BLOCKS - 1, 599);
            }
            check(&section, &format!("{kinds} kinds, {order}"));
        }
    }
    // A block entity's block among plain ones.
    let mut section = Section::default();
    section.blocks.set(0, 2);
    section.blocks.set(70, 1);
    check(&section, "block entity");
    // Biomes of every width, in order, reversed, with a stale entry and two
    // stored indices past the table (both sent as plains).
    for kinds in [1u32, 2, 3, 5, 6, 8] {
        for order in ["in order", "reversed", "stale"] {
            let mut section = Section {
                biomes: PalettedContainer::new(BLOCK_BIOME_STRATEGY, 0),
                ..Section::default()
            };
            for i in 0..BLOCKS {
                let at = if order == "reversed" {
                    BLOCKS - 1 - i
                } else {
                    i
                };
                section.biomes.set(at, (at as u32 / 5) % kinds);
            }
            if order == "stale" {
                section.biomes.set(BLOCKS - 1, 40);
                section.biomes.set(BLOCKS - 1, 0);
            }
            check(&section, &format!("{kinds} biomes, {order}"));
        }
    }
    // Both ways were taken: straight from the stored words, and not.
    assert!(blocks_sent_stored >= 5, "{blocks_sent_stored}");
    assert!(biomes_sent_stored >= 5, "{biomes_sent_stored}");
}

#[test]
fn a_batch_encodes_each_shared_section_once() {
    let encoder = encoder();
    let air = Arc::new(Section::default());
    let mut stone = Section::default();
    stone.blocks = horizon_core::paletted::PalettedContainer::new(stone.blocks.strategy(), 1);
    let stone = Arc::new(stone);
    let mut edited = Chunk::empty(9, 9);
    edited.set(3, MIN_Y + 40, 5, 2);
    let mixed = edited.sections[2].clone();
    let (mut a, mut b) = (Chunk::empty(0, 0), Chunk::empty(1, 0));
    for (i, s) in a.sections.iter_mut().enumerate() {
        *s = if i % 2 == 0 {
            air.clone()
        } else {
            stone.clone()
        };
    }
    for (i, s) in b.sections.iter_mut().enumerate() {
        *s = if i % 3 == 0 {
            stone.clone()
        } else {
            air.clone()
        };
    }
    a.sections[7] = mixed.clone();
    b.sections[5] = mixed.clone();
    let job = encoder.job(&[&a, &b]).unwrap();
    assert_eq!(job.sections.len(), 3);
    job.run();
    encoder.keep(&job);
    for s in [&air, &stone, &mixed] {
        let kept = encoder
            .cached(s, |e| e.wire.clone())
            .expect("kept by the job");
        assert_eq!(&*kept.0, fresh(&encoder, s));
    }
    for c in [&a, &b] {
        let expected: Vec<u8> = c.sections.iter().flat_map(|s| fresh(&encoder, s)).collect();
        assert_eq!(encoder.encode(c, &HashMap::new()).chunk.buffer, expected);
    }
}

#[test]
fn uniform_and_mixed_sections_report_the_same_occupancy() {
    let encoder = encoder();
    let mut chunk = Chunk::empty(0, 0);
    for (i, state) in [(1, 1), (4, 2), (10, 99)] {
        let section = Arc::make_mut(&mut chunk.sections[i]);
        section.blocks =
            horizon_core::paletted::PalettedContainer::new(section.blocks.strategy(), state);
    }
    chunk.set(1, MIN_Y + 7 * 16, 1, 1);
    assert_eq!(encoder.occupied(&chunk), SectionMask::from_iter([1, 4, 7]));
    chunk.set(1, MIN_Y + 7 * 16, 1, 0);
    assert_eq!(encoder.occupied(&chunk), SectionMask::from_iter([1, 4]));
}

#[test]
fn cached_sections_follow_edits() {
    let encoder = encoder();
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(1, MIN_Y + 2, 3, 1);
    let before = encoder.encode(&chunk, &HashMap::new());
    assert_eq!(encoder.occupied(&chunk), SectionMask::single(0));
    assert_eq!(
        &*encoder.section_wire(&chunk.sections[0]).0,
        fresh(&encoder, &chunk.sections[0])
    );
    // An edit moves the section: the cache sees a new one.
    chunk.set(4, MIN_Y + 20, 4, 2);
    chunk.set(1, MIN_Y + 2, 3, 0);
    assert_eq!(encoder.occupied(&chunk), SectionMask::single(1));
    let after = encoder.encode(&chunk, &HashMap::new());
    assert_ne!(before.chunk.buffer, after.chunk.buffer);
    let mut expected = Vec::new();
    for s in &chunk.sections {
        expected.extend(fresh(&encoder, s));
    }
    assert_eq!(after.chunk.buffer, expected);
}

#[test]
fn light_layers_pack_two_blocks_per_byte() {
    let mut chunk = Chunk::empty(0, 0);
    let mut light = Box::new([0u8; 4096]);
    for (i, v) in light.iter_mut().enumerate() {
        *v = (i * 37 % 251) as u8;
    }
    Arc::make_mut(&mut chunk.sections[3]).light = Light::full(&light);
    let data = light_data(&chunk.sections, SectionMask::ALL);
    // Layer 4 holds section 3. Below the world (layer 0) there is no sky
    // light, so the sky layers listed start at layer 1; section 3 has the
    // only block light.
    let (sky, block) = (&data.sky[3], &data.block[0]);
    for j in 0..4096 {
        let (s, b) = if j & 1 == 0 {
            (sky[j >> 1] & 15, block[j >> 1] & 15)
        } else {
            (sky[j >> 1] >> 4, block[j >> 1] >> 4)
        };
        assert_eq!((s, b), (light[j] >> 4, light[j] & 15), "block {j}");
    }
}

#[test]
fn cached_light_follows_edits() {
    let encoder = encoder();
    let mut chunk = Chunk::empty(0, 0);
    let mut light = Box::new([0x5Au8; 4096]);
    Arc::make_mut(&mut chunk.sections[2]).light = Light::full(&light);
    let first = encoder.encode(&chunk, &HashMap::new()).light;
    assert_eq!(first, light_data(&chunk.sections, SectionMask::ALL));
    // Relighting moves the section, so the cached layers aren't reused.
    light[7] = 0xF3;
    Arc::make_mut(&mut chunk.sections[2]).light = Light::full(&light);
    let second = encoder.encode(&chunk, &HashMap::new()).light;
    assert_ne!(first, second);
    assert_eq!(second, light_data(&chunk.sections, SectionMask::ALL));
    // Sent again unchanged (a player coming back in range), the same light.
    assert_eq!(encoder.encode(&chunk, &HashMap::new()).light, second);
}

/// A light update carries the layers of the sections that changed, and
/// only those.
#[test]
fn light_updates_carry_the_changed_sections() {
    let encoder = encoder();
    let mut chunk = Chunk::empty(0, 0);
    // Sky light 5 and block light 10 in section 2, others in section 5.
    Arc::make_mut(&mut chunk.sections[2]).light = Light::full(&Box::new([0x5A; 4096]));
    Arc::make_mut(&mut chunk.sections[5]).light = Light::full(&Box::new([0x21; 4096]));
    let mut changed = SectionMask::EMPTY;
    changed.insert(2);
    let bytes = encoder.light_update(&chunk, changed);
    let mut r = horizon_protocol::buf::Reader::new(&bytes);
    let id = r.varint().unwrap();
    let Ok(play::Clientbound::LightUpdate(update)) = play::Clientbound::decode(id, r.rest()) else {
        panic!("not a light update");
    };
    let light = update.light;
    // Light section 3 holds section 2, the only one sent.
    let bit = horizon_protocol::buf::bit;
    let sent = |mask: &[u8]| {
        (0..SECTIONS + 2)
            .filter(|&b| bit(mask, b))
            .collect::<Vec<_>>()
    };
    assert_eq!(sent(&light.sky_mask), [3]);
    assert_eq!(sent(&light.block_mask), [3]);
    assert_eq!(light.sky, [vec![0x55; 2048]]);
    assert_eq!(light.block, [vec![0xAA; 2048]]);
}

#[test]
fn light_masks_cover_the_world_plus_borders() {
    let chunk = Chunk::empty(0, 0);
    // A column with nothing around it has no light layers at all.
    assert!(
        light_data(&chunk.sections, SectionMask::EMPTY)
            .sky
            .is_empty()
    );
    let data = light_data(&chunk.sections, SectionMask::ALL);
    // Default sections are full sky light and no block light.
    assert_eq!(data.sky.len(), SECTIONS + 1);
    assert_eq!(data.block.len(), 0);
    assert_eq!(data.sky[0][0], 0xFF);
    assert!(horizon_protocol::buf::bit(&data.empty_block_mask, 5));
}

#[test]
fn the_body_is_the_packet_encoded() {
    let builtin = Builtin::parse(
        r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:chest": {"protocol_id": 1},
                "minecraft:sign": {"protocol_id": 7}}}}"#,
    )
    .unwrap();
    let states = [
        "minecraft:air",
        "minecraft:stone",
        "minecraft:chest",
        "minecraft:oak_sign",
    ]
    .map(|n| (Arc::<str>::from(n), false));
    let mut encoder = ChunkEncoder::new(states, &builtin, &[], &[]);
    let mut chunk = Chunk::empty(-7, 12);
    // Every kind of light section: uniform dark, uniform lit, sky and
    // block light varying, none at all.
    let mut light = Box::new([0u8; 4096]);
    for (i, v) in light.iter_mut().enumerate() {
        *v = (i * 53 % 256) as u8;
    }
    Arc::make_mut(&mut chunk.sections[4]).light = Light::full(&light);
    Arc::make_mut(&mut chunk.sections[5]).light = Light::Uniform(0x07);
    Arc::make_mut(&mut chunk.sections[6]).light = Light::Uniform(0);
    Arc::make_mut(&mut chunk.sections[7]).light = Light::full(&Box::new([0x30; 4096]));
    for (x, y, z, state) in [
        (3, 70, 9, 1),
        (5, 70, 5, 2),
        (0, -60, 15, 2),
        (15, 300, 0, 1),
        (8, 64, 1, 3),
    ] {
        chunk.set(x, y, z, state);
    }
    // A sign's update tag goes with the column.
    let mut entities = HashMap::new();
    entities.insert(
        (-7 * 16 + 8, 64, 12 * 16 + 1),
        BlockEntity::Sign(crate::signs::SignData::default()),
    );
    let packet = |encoder: &ChunkEncoder, around: SectionMask| {
        let mut packet = encoder.encode_blocks(&chunk, &entities);
        packet.light = encoder.light_data(&chunk, around);
        horizon_protocol::packets::play::Clientbound::LevelChunkWithLight(packet).encode()
    };
    let sent = encoder
        .encode_blocks(&chunk, &entities)
        .chunk
        .block_entities;
    assert_eq!(sent.len(), 3);
    assert!(sent.iter().any(|e| e.tag != Tag::End));
    for around in [
        SectionMask::EMPTY,
        SectionMask::single(0),
        SectionMask::from_iter([5, 7]),
        SectionMask::single(23),
        SectionMask::ALL,
    ] {
        assert_eq!(
            encoder.body(&chunk, &entities, around),
            packet(&encoder, around),
            "around {around:?}"
        );
    }
    encoder.set_dimension(LevelShape::NETHER);
    assert_eq!(
        encoder.body(&chunk, &entities, SectionMask::ALL),
        packet(&encoder, SectionMask::ALL)
    );
}

/// Columns whose sections and heightmaps the warm-up threads made give
/// the bytes each gives on its own, also with a column twice and its
/// neighbours' sections deciding the light layers.
#[test]
fn stored_palette_ids_pack_as_the_values_do() {
    // Lists with values held twice and ids no entry uses, as `set` can
    // leave them, at every list width blocks use.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for len in [2usize, 3, 15, 16, 17, 40, 200, 256] {
        let list: Vec<u32> = (0..len).map(|_| next(30_000) as u32).collect();
        let mut list = list;
        list[len - 1] = list[0];
        let used = (len - 1).max(1) as u64;
        let raw: Vec<u16> = (0..BLOCKS).map(|_| next(used) as u16).collect();
        let values: Vec<i32> = raw.iter().map(|&r| list[usize::from(r)] as i32).collect();
        let (palette, ids, uses) = network_palette(&list, &raw);
        assert_eq!(
            Paletted::from_palette(palette, &ids, Strategy::Blocks, 15),
            Paletted::from_values(&values, Strategy::Blocks, 15),
            "{len} stored ids"
        );
        assert_eq!(
            uses.iter().map(|&n| i32::from(n)).sum::<i32>(),
            BLOCKS as i32
        );
    }
}

#[test]
fn warmed_columns_give_the_same_bodies() {
    let builtin = Builtin::parse(
        r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:sign": {"protocol_id": 7}}}}"#,
    )
    .unwrap();
    let states = [
        "minecraft:air",
        "minecraft:stone",
        "minecraft:water",
        "minecraft:oak_sign",
    ]
    .map(|n| (Arc::<str>::from(n), n.ends_with("water")));
    let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    for x in -2..2 {
        for z in -2..2 {
            let mut chunk = Chunk::empty(x, z);
            let n = (x * 7 + z * 13).rem_euclid(17);
            for i in 0..40 + n * 30 {
                let (bx, bz) = ((i * 5 + n) % 16, (i * 11) % 16);
                chunk.set(bx, MIN_Y + (i * 37 + n * 50) % 384, bz, 1 + (i % 3) as u32);
            }
            let mut light = Box::new([0u8; 4096]);
            for (i, v) in light.iter_mut().enumerate() {
                *v = (i * 31 + n as usize) as u8;
            }
            Arc::make_mut(&mut chunk.sections[(n % 24) as usize]).light = Light::full(&light);
            world.block_entities.insert(
                (x * 16 + 2, 70, z * 16 + 3),
                BlockEntity::Sign(crate::signs::SignData::default()),
            );
            chunk.set(2, 70, 3, 3);
            world.chunks.insert((x, z), Arc::new(chunk));
        }
    }
    let mut keys: Vec<(i32, i32)> = (-2..2).flat_map(|x| (-2..2).map(move |z| (x, z))).collect();
    keys.push(keys[5]);
    let chunks: Vec<&Chunk> = keys
        .iter()
        .map(|k| &**world.chunks.get(k).unwrap())
        .collect();
    // (air, fluid, blocks motion, blocks motion and is not leaves) per state.
    let tables = Arc::new(crate::save::SaveTables::for_heightmaps(
        crate::assets::Properties::for_tests(&[
            (true, false, false, false),
            (false, false, true, true),
            (false, true, true, true),
            (false, false, false, false),
        ]),
    ));
    let mut alone = ChunkEncoder::new(states.clone(), &builtin, &[], &[]);
    alone.tables = Some(tables.clone());
    let expected: Vec<Vec<u8>> = chunks.iter().map(|c| alone.body_in(c, &world)).collect();
    let mut warmed = ChunkEncoder::new(states.clone(), &builtin, &[], &[]);
    warmed.tables = Some(tables);
    let bodies = |encoder: &ChunkEncoder| -> Vec<Vec<u8>> {
        chunks.iter().map(|c| encoder.body_in(c, &world)).collect()
    };
    assert!(chunks.len() * SECTIONS >= WARM_MIN);
    warmed.warm(&chunks);
    assert_eq!(bodies(&warmed), expected);
    // Run on this thread alone, the job makes every column's heightmaps
    // (once for the column there twice) and sections.
    let mut cold = ChunkEncoder::new(states, &builtin, &[], &[]);
    cold.tables = alone.tables.clone();
    let job = cold.job(&chunks).unwrap();
    assert_eq!((job.columns.len(), job.sections.len()), (16, 16 * SECTIONS));
    job.run();
    cold.keep(&job);
    assert_eq!(cold.heights.lock().unwrap().len(), 16);
    assert_eq!(bodies(&cold), expected);
    // Again, from the cache, with nothing left to warm.
    warmed.warm(&chunks);
    assert_eq!(bodies(&warmed), expected);
    warmed.warm(&[]);
}

/// A far chunk's body (`lan::far`) leaves nothing of it cached, and is the same each time.
#[test]
fn a_body_alone_leaves_nothing_cached() {
    let encoder = encoder();
    let mut chunk = Chunk::empty(3, -1);
    chunk.set(1, 64, 1, 1);
    let body = encoder.body_alone(&chunk);
    assert!(encoder.cache.lock().unwrap().is_empty());
    assert!(encoder.heights.lock().unwrap().is_empty());
    assert_eq!(encoder.detached().body_alone(&chunk), body);
    assert_eq!(encoder.body_alone(&chunk), body);
}

#[test]
fn a_nether_column_sends_its_sixteen_sections_without_sky_light() {
    let chunk = Chunk::empty(0, 0);
    let mut encoder = ChunkEncoder::new(
        [("minecraft:air".into(), false)],
        &Builtin::default(),
        &[],
        &[],
    );
    let overworld = encoder.encode(&chunk, &HashMap::new());
    encoder.set_dimension(LevelShape::NETHER);
    let nether = encoder.encode(&chunk, &HashMap::new());
    // An all-air section is the same bytes wherever it is.
    let per_section = overworld.chunk.buffer.len() / SECTIONS;
    assert_eq!(nether.chunk.buffer.len(), per_section * 16);
    assert!(nether.light.sky.is_empty() && nether.light.sky_mask.is_empty());
    // Block light layers: one below and one above the sixteen sections.
    assert!(horizon_protocol::buf::bit(
        &nether.light.empty_block_mask,
        17
    ));
    assert!(!horizon_protocol::buf::bit(
        &nether.light.empty_block_mask,
        18
    ));
}

#[test]
fn a_tall_column_sends_its_whole_height() {
    let shape = LevelShape::new(-64, 2096, 2096, true, false).unwrap();
    let mut chunk = Chunk::with_layout(0, 0, shape.column());
    chunk.set(3, 2000, 4, 1);
    let mut encoder = encoder();
    let vanilla = encoder.encode(&Chunk::empty(0, 0), &HashMap::new());
    encoder.set_dimension(shape);
    let tall = encoder.encode(&chunk, &HashMap::new());
    // 131 sections, one of them holding stone instead of air: longer than
    // 131 air sections, and the sky light layers reach one above the top.
    let per_section = vanilla.chunk.buffer.len() / SECTIONS;
    assert!(tall.chunk.buffer.len() > per_section * 131);
    assert_eq!(tall.light.sky.len(), 132);
}

#[test]
fn beacon_gateway_and_heart_update_tags_load_on_the_client() {
    use crate::containers::{Beacon, CreakingHeart, EndGateway};
    // What a client loads from the tag (handleBlockEntityData).
    let load = |id: &str, entity: BlockEntity| {
        let Some(Tag::Compound(mut tag)) = entity_tag(&entity, false) else {
            panic!("no update tag for {id}");
        };
        tag.insert("id".into(), Tag::String(id.into()));
        for k in ["x", "y", "z"] {
            tag.insert(k.into(), Tag::Int(0));
        }
        crate::save::decode_block_entity(&Tag::Compound(tag))
            .expect("loads")
            .1
    };
    let beacon = Beacon {
        levels: 4,
        primary: Some("minecraft:speed".into()),
        secondary: Some("minecraft:regeneration".into()),
        ..Default::default()
    };
    let beacon = BlockEntity::Beacon(Box::new(beacon));
    // getUpdateTag (saveCustomOnly) carries Levels; loadAdditional never reads them.
    assert_eq!(
        entity_tag(&beacon, false).unwrap().get("Levels"),
        Some(&Tag::Int(4))
    );
    let BlockEntity::Beacon(b) = load("minecraft:beacon", beacon) else {
        panic!("not a beacon");
    };
    assert_eq!(b.levels, 0);
    assert_eq!(b.primary.as_deref(), Some("minecraft:speed"));
    assert_eq!(b.secondary.as_deref(), Some("minecraft:regeneration"));
    let gateway = EndGateway {
        age: 150,
        exit_portal: Some([8, 100, 0]),
        exact_teleport: false,
    };
    let tag = entity_tag(&BlockEntity::EndGateway(gateway.clone()), false).unwrap();
    assert_eq!(tag.get("ExactTeleport"), None);
    let BlockEntity::EndGateway(g) = load(
        "minecraft:end_gateway",
        BlockEntity::EndGateway(gateway.clone()),
    ) else {
        panic!("not a gateway");
    };
    assert_eq!(g, gateway);
    let exact = EndGateway {
        exact_teleport: true,
        ..gateway
    };
    let tag = entity_tag(&BlockEntity::EndGateway(exact.clone()), false).unwrap();
    assert_eq!(tag.get("ExactTeleport"), Some(&Tag::Byte(1)));
    let BlockEntity::EndGateway(g) = load(
        "minecraft:end_gateway",
        BlockEntity::EndGateway(exact.clone()),
    ) else {
        panic!("not a gateway");
    };
    assert_eq!(g, exact);
    let heart = CreakingHeart {
        creaking: Some((Some(7), [1, 2, 3, 4])),
        ..Default::default()
    };
    let BlockEntity::CreakingHeart(h) = load(
        "minecraft:creaking_heart",
        BlockEntity::CreakingHeart(Box::new(heart)),
    ) else {
        panic!("not a creaking heart");
    };
    assert_eq!(h.creaking, Some((None, [1, 2, 3, 4])));
    // Without a protector the tag is empty.
    let lone = entity_tag(&BlockEntity::CreakingHeart(Box::default()), false);
    assert_eq!(
        lone,
        Some(Tag::Compound(horizon_core::nbt::Compound::new()))
    );
}

#[test]
fn trial_spawner_update_tag_has_the_countdown_only_when_active() {
    let spawner = |next_mob_spawns_at| {
        BlockEntity::TrialSpawner(Box::new(crate::chunk::block_entity::TrialSpawner {
            next_mob_spawns_at,
            ..Default::default()
        }))
    };
    let countdown = |tag: Option<Tag>| tag.and_then(|t| t.get("next_mob_spawns_at").cloned());
    // getUpdateTag(ACTIVE) writes it whatever its value, 0 included.
    assert_eq!(
        countdown(entity_tag(&spawner(1234), true)),
        Some(Tag::Long(1234))
    );
    assert_eq!(countdown(entity_tag(&spawner(0), true)), Some(Tag::Long(0)));
    // Any other state leaves it out: no spawn data either, so no tag.
    assert_eq!(entity_tag(&spawner(1234), false), None);
    // The encoder decides from the block state of the spawner.
    let mut encoder = ChunkEncoder::new(
        [
            "minecraft:air",
            "minecraft:trial_spawner",
            "minecraft:trial_spawner",
        ]
        .map(|n| (Arc::<str>::from(n), false)),
        &horizon_protocol::registry::Builtin::default(),
        &[],
        &[],
    );
    encoder.trial_active = vec![2];
    let at = (0, 64, 0);
    assert_eq!(
        countdown(encoder.update_tag(at, 2, &spawner(7))),
        Some(Tag::Long(7))
    );
    assert_eq!(encoder.update_tag(at, 1, &spawner(7)), None);
}

/// The section map counts the bytes of the wires it holds, and lets go of the wires of
/// sections that are gone, of those unread for too long, and of the least recently read ones
/// when it has to make room.
#[test]
fn the_section_map_drops_gone_sections_old_wires_and_the_least_read() {
    let encoder = encoder();
    let mut chunk = Chunk::empty(0, 0);
    for y in [2, 20, 40, 60] {
        chunk.set(1, MIN_Y + y, 3, 1);
    }
    let sections: Vec<_> = (0..4).map(|i| chunk.sections[i].clone()).collect();
    let keys: Vec<usize> = sections.iter().map(|s| Arc::as_ptr(s) as usize).collect();
    let key = |i: usize| keys[i];
    let mut map = SectionMap::default();
    let made = Made {
        kept: true,
        batch: 1,
        cost_us: 7,
    };
    for s in &sections {
        let wire = encoder.coder.wire(s);
        map.store(&encoder.coder, s, wire, made);
    }
    let held = |map: &SectionMap| {
        map.values()
            .filter_map(|e| e.wire.as_ref())
            .map(wire_len)
            .sum::<usize>()
    };
    assert!(map.bytes > 0);
    assert_eq!(map.bytes, held(&map));
    // A wire read by a later batch is a hit: it counts, and is not the least recently read.
    for (i, used) in [(0, 50), (1, 10), (2, 30), (3, 40)] {
        map.map.get_mut(&key(i)).unwrap().used = used;
    }
    assert!(map.read(key(1), 2).is_some());
    assert_eq!(map.map[&key(1)].hits, 1);
    map.map.get_mut(&key(1)).unwrap().used = 10;
    // Room for one wire: the least recently read go until it is made.
    let one = wire_len(map.map[&key(2)].wire.as_ref().unwrap());
    assert!(map.evict(one) >= one);
    assert!(
        map.map[&key(1)].wire.is_none(),
        "the oldest read goes first"
    );
    assert_eq!(map.bytes, held(&map));
    // Wires unread for longer than the limit go; what was read lately stays.
    map.sweep(60, &|_| 25);
    let live: Vec<_> = (0..4)
        .filter(|&i| map.map[&key(i)].wire.is_some())
        .collect();
    assert_eq!(live, [0, 3]);
    assert_eq!(map.bytes, held(&map));
    // A section nothing holds any more goes, entry and all.
    let gone = key(0);
    drop(chunk);
    drop(sections);
    map.sweep(60, &|_| u32::MAX);
    assert!(map.get(&gone).is_none());
    assert_eq!(map.bytes, held(&map));
}

/// What a batch made and nobody settled does not stay for ever.
#[test]
fn a_wire_held_for_a_batch_that_never_ended_goes_after_a_while() {
    let encoder = encoder();
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(1, MIN_Y + 2, 3, 1);
    let section = chunk.sections[0].clone();
    let mut map = SectionMap::default();
    let made = Made {
        kept: false,
        batch: 1,
        cost_us: 0,
    };
    map.store(&encoder.coder, &section, encoder.coder.wire(&section), made);
    assert!(map.bytes > 0);
    let now = now_ms();
    map.sweep(now, &|_| STRAY_MS);
    assert!(map.bytes > 0, "still wanted by its batch");
    map.sweep(now.wrapping_add(STRAY_MS + 1), &|_| STRAY_MS);
    assert_eq!(map.bytes, 0);
}

#[test]
fn solo_mode_reuses_warmed_batch_then_clears_wire_and_heightmaps() {
    let mut encoder = encoder();
    let tables = Arc::new(crate::save::SaveTables::for_heightmaps(
        crate::assets::Properties::for_tests(&[
            (true, false, false, false),
            (false, false, true, true),
            (false, true, true, true),
        ]),
    ));
    encoder.tables = Some(tables.clone());
    let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(1, MIN_Y + 2, 3, 1);
    chunk.set(2, MIN_Y + 20, 4, 2);
    world.chunks.insert((0, 0), Arc::new(chunk));
    let col = &*world.chunks[&(0, 0)];

    // Without retention an uncached encode leaves no wire or heightmaps cached.
    encoder.set_retain_wire(false);
    let expected = encoder.body_in(col, &world);
    assert!(encoder.heights.lock().unwrap().is_empty());
    assert!(
        encoder
            .cache
            .lock()
            .unwrap()
            .values()
            .all(|e| e.wire.is_none())
    );

    // Warming stages heightmaps and wire bytes; heightmaps() and section_wire() reuse them
    // while retention is off, and clear_batch_wire() drops them afterward while keeping
    // `non_air` entries intact.
    let job = encoder.job(&[col]).unwrap();
    job.run();
    encoder.keep(&job);
    let warmed_maps =
        cached_heights(&encoder.heights.lock().unwrap(), col).expect("warm populated heightmaps");
    let warmed_wire = encoder
        .cached(&col.sections[0], |e| e.wire.clone())
        .expect("warm populated section wire");
    assert!(Arc::ptr_eq(&encoder.heightmaps(col, &tables), &warmed_maps));
    assert!(Arc::ptr_eq(
        &encoder.section_wire(&col.sections[0]).0,
        &warmed_wire.0
    ));
    assert_eq!(encoder.body_in(col, &world), expected);
    encoder.clear_batch_wire(&[col]);
    assert!(encoder.heights.lock().unwrap().is_empty());
    assert!(
        encoder
            .cache
            .lock()
            .unwrap()
            .values()
            .all(|e| e.wire.is_none())
    );
    assert!(!encoder.cache.lock().unwrap().is_empty());

    // Retention keeps what a batch made across clear_batch_wire(), and a later batch reads it back.
    encoder.set_retain_wire(true);
    encoder.set_zones(vec![(0, 0, 0, 0)]);
    let job = encoder.job(&[col]).unwrap();
    job.run();
    encoder.keep(&job);
    assert_eq!(encoder.body_in(col, &world), expected);
    encoder.clear_batch_wire(&[col]);
    assert_eq!(encoder.heights.lock().unwrap().len(), 1);
    assert!(
        encoder
            .cache
            .lock()
            .unwrap()
            .values()
            .any(|e| e.wire.is_some())
    );
    assert_eq!(encoder.body_in(col, &world), expected);
    // The original rule drops what is kept when retention ends; the others let it age out.
    encoder.set_retain_wire(false);
    encoder.set_zones(Vec::new());
    if Policy::get().legacy {
        assert!(encoder.heights.lock().unwrap().is_empty());
        assert!(
            encoder
                .cache
                .lock()
                .unwrap()
                .values()
                .all(|e| e.wire.is_none())
        );
    }
}

#[test]
fn section_map_retain_live_shrinks_capacity_after_mass_section_drop() {
    let encoder = encoder();
    let mut map = SectionMap::default();
    let mut sections: Vec<Arc<Section>> = (0..3000).map(|_| Arc::new(Section::default())).collect();
    for section in &sections {
        map.entry(&encoder.coder, section);
    }
    assert_eq!(map.len(), 3000);
    let cap_before = map.capacity();
    assert!(cap_before >= 3000);

    sections.truncate(100);
    map.retain_live(Why::Dead);
    assert_eq!(map.len(), 100);
    assert!(
        map.capacity() * 2 <= cap_before,
        "expected capacity to shrink by >=2x after dropping 2900/3000 sections: before={cap_before}, after={}",
        map.capacity()
    );
}
