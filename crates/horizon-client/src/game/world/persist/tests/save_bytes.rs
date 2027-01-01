/// A one-chunk save, a multi-chunk batch, and the single-chunk
/// `with_entities` path eager saves use encode identically with comparators,
/// hoppers and moving pistons across chunk borders.
#[test]
#[ignore = "daily"]
fn save_bytes_match_single_batch_and_eager_paths_across_chunk_borders() {
    use crate::game::machines::HopperState;
    use horizon_client::{containers::BlockEntity, save};
    use horizon_core::{geometry::Direction, nbt::Limits};
    use horizon_mod_runtime::attachments::Attachments;
    use horizon_world::level::MovingPiston;
    use sha2::{Digest, Sha256};

    super::super::native_entity_refs::tests::with_game(|game| {
        game.world.game_time = 1234;
        let registry = &game.pack.assets.registry;
        let comparator = registry.default_state("minecraft:comparator").unwrap().0;
        let hopper = registry.default_state("minecraft:hopper").unwrap().0;
        let barrel = registry.default_state("minecraft:barrel").unwrap().0;
        let stone = registry.default_state("minecraft:stone").unwrap().0;
        let stone_state = registry.default_state("minecraft:stone").unwrap();
        let raw = |id: &str, p: (i32, i32, i32), key: &str, value: i32| {
            Tag::compound([
                ("id", Tag::String(id.into())),
                ("x", Tag::Int(p.0)),
                ("y", Tag::Int(p.1)),
                ("z", Tag::Int(p.2)),
                (key, Tag::Int(value)),
                (
                    "components",
                    Tag::compound([(
                        "minecraft:custom_data",
                        Tag::compound([("mark", Tag::String("preserved".into()))]),
                    )]),
                ),
            ])
        };
        let unknown = |p: (i32, i32, i32), mark: &str| {
            Tag::compound([
                ("id", Tag::String("example:kept".into())),
                ("x", Tag::Int(p.0)),
                ("y", Tag::Int(p.1)),
                ("z", Tag::Int(p.2)),
                ("mark", Tag::String(mark.into())),
            ])
        };
        let set = |chunk: &mut Chunk, state: u32, (x, y, z): (i32, i32, i32)| {
            assert_eq!((x >> 4, z >> 4), (chunk.x, chunk.z));
            chunk.set(x & 15, y, z & 15, state);
        };

        let keys = [(0, 0), (1, 0), (0, 1), (1, 1)];
        let mut chunks = Vec::new();
        for &(cx, cz) in &keys {
            let mut chunk = Chunk::empty(cx, cz);
            chunk.lit = true;
            match (cx, cz) {
                (0, 0) => {
                    for p in [(14, 64, 15), (15, 64, 15)] {
                        set(&mut chunk, comparator, p);
                    }
                    set(&mut chunk, hopper, (15, 65, 15));
                    set(&mut chunk, stone, (5, 64, 5));
                    set(&mut chunk, stone, (5, 65, 5));
                    let mut extras = ChunkExtras::default();
                    extras.block_entities.push(raw(
                        "minecraft:comparator",
                        (14, 64, 15),
                        "OutputSignal",
                        1,
                    ));
                    extras.block_entities.push(raw(
                        "minecraft:comparator",
                        (15, 64, 15),
                        "OutputSignal",
                        2,
                    ));
                    extras.block_entities.push(unknown((2, 60, 2), "kept"));
                    extras
                        .block_entities
                        .push(unknown((14, 66, 15), "piston replaced"));
                    extras.block_entity_sources.push((
                        (15, 65, 15),
                        raw("minecraft:hopper", (15, 65, 15), "TransferCooldown", 30),
                    ));
                    chunk.saved = Some(Arc::new(extras));
                }
                (1, 0) => {
                    for p in [(16, 64, 15), (17, 64, 15)] {
                        set(&mut chunk, comparator, p);
                    }
                    for p in [(16, 65, 15), (17, 65, 15)] {
                        set(&mut chunk, hopper, p);
                    }
                    let mut extras = ChunkExtras::default();
                    extras.block_entities.push(raw(
                        "minecraft:comparator",
                        (17, 64, 15),
                        "OutputSignal",
                        4,
                    ));
                    extras.block_entities.push(unknown((1, 62, 2), "kept"));
                    extras.block_entity_sources.push((
                        (17, 65, 15),
                        raw("minecraft:hopper", (17, 65, 15), "TransferCooldown", 31),
                    ));
                    extras.block_entity_sources.push((
                        (16, 65, 15),
                        raw("minecraft:hopper", (16, 65, 15), "TransferCooldown", 32),
                    ));
                    chunk.saved = Some(Arc::new(extras));
                }
                (0, 1) => {
                    set(&mut chunk, comparator, (15, 64, 16));
                    set(&mut chunk, hopper, (15, 65, 16));
                    let mut extras = ChunkExtras::default();
                    extras
                        .block_entities
                        .push(unknown((2, 61, 2), "before comparator"));
                    extras.block_entity_sources.push((
                        (15, 65, 16),
                        raw("minecraft:hopper", (15, 65, 16), "TransferCooldown", 33),
                    ));
                    chunk.saved = Some(Arc::new(extras));
                }
                (1, 1) => {
                    set(&mut chunk, comparator, (16, 64, 16));
                    set(&mut chunk, hopper, (16, 65, 16));
                    let mut extras = ChunkExtras::default();
                    extras.block_entities.push(raw(
                        "minecraft:comparator",
                        (16, 64, 16),
                        "OutputSignal",
                        6,
                    ));
                    extras.block_entity_sources.push((
                        (16, 65, 16),
                        raw("minecraft:hopper", (16, 65, 16), "TransferCooldown", 34),
                    ));
                    chunk.saved = Some(Arc::new(extras));
                }
                _ => unreachable!(),
            }
            set(&mut chunk, barrel, (cx * 16 + 3, 63, cz * 16 + 3));
            chunks.push(Arc::new(chunk));
        }

        let hopper_positions = [
            (15, 65, 15),
            (16, 65, 15),
            (17, 65, 15),
            (15, 65, 16),
            (16, 65, 16),
            (5, 65, 5),
        ];
        for &p in &hopper_positions {
            game.world
                .block_entities
                .insert(p, BlockEntity::Chest(vec![None; 27]));
        }
        for (index, &(cx, cz)) in keys.iter().enumerate() {
            let p = (cx * 16 + 3, 63, cz * 16 + 3);
            game.world
                .block_entities
                .insert(p, BlockEntity::Chest(vec![None; 27]));
            let saved = Tag::compound([(
                "save_tick_test",
                Tag::compound([(
                    "counter",
                    Tag::compound([("value", Tag::Int(index as i32 + 7))]),
                )]),
            )]);
            let Tag::Compound(saved) = saved else {
                unreachable!()
            };
            game.world
                .block_entities
                .restore_attachments(p, Attachments::from_nbt(saved));
        }

        let comparator_entries = [
            ((14, 64, 15), 15),
            ((15, 64, 15), 7),
            ((16, 64, 15), 3),
            ((17, 64, 15), 11),
            ((15, 64, 16), 9),
            ((16, 64, 16), 13),
            ((5, 64, 5), 4),
        ];
        for &((x, y, z), output) in &comparator_entries {
            game.block_ticks
                .comparator_outputs
                .insert(BlockPos::new(x, y, z), output);
        }
        for (index, &(x, y, z)) in hopper_positions.iter().enumerate() {
            game.block_activity
                .hoppers
                .insert((x, y, z), HopperState::with_cooldown(index as i32 * 5 + 1));
        }
        let pistons = [
            ((16, 66, 15), Direction::East, 1),
            ((15, 66, 15), Direction::West, 2),
            ((16, 66, 16), Direction::South, 3),
            ((15, 66, 16), Direction::North, 4),
            ((17, 66, 15), Direction::Up, 5),
            ((14, 66, 15), Direction::Down, 6),
        ];
        for &((x, y, z), direction, id) in &pistons {
            game.block_ticks.moving_pistons.push((
                BlockPos::new(x, y, z),
                MovingPiston {
                    moved_state: stone_state,
                    direction,
                    extending: id % 2 == 0,
                    source: id % 3 == 0,
                    progress: 0.25 * id as f32,
                    progress_o: 0.25 * id as f32,
                    last_ticked: id,
                    death_ticks: 0,
                    id: id as u64,
                },
            ));
        }

        let encode = |chunk: &Chunk| -> Vec<u8> {
            let root = save::encode(chunk, registry, world_biomes!(game));
            horizon_core::nbt::write_named(&root, Limits::saved()).unwrap()
        };
        let single: Vec<Vec<u8>> = chunks
            .iter()
            .map(|chunk| {
                let mut saved = horizon_client::save::chunks_with_revised_block_entities(
                    [chunk],
                    &game.world.block_entities,
                    &game.world.block_names,
                )
                .pop()
                .unwrap();
                game.attach_save_data(&mut saved);
                encode(&saved)
            })
            .collect();
        let eager: Vec<Vec<u8>> = chunks
            .iter()
            .map(|chunk| {
                let saved = game.with_entities([chunk]);
                assert_eq!(saved.len(), 1);
                encode(&saved[0])
            })
            .collect();
        let batch = game.with_entities(&chunks);
        assert_eq!(batch.len(), chunks.len());
        let batched: Vec<Vec<u8>> = batch.iter().map(|chunk| encode(chunk)).collect();

        for (index, key) in keys.iter().enumerate() {
            assert_eq!(single[index], eager[index], "{key:?} single vs eager");
            assert_eq!(single[index], batched[index], "{key:?} single vs batch");
        }
        let digest = |bytes: &[Vec<u8>]| {
            let mut hasher = Sha256::new();
            for chunk in bytes {
                hasher.update(chunk);
                hasher.update((chunk.len() as u64).to_le_bytes());
            }
            hasher
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        let single_hash = digest(&single);
        assert_eq!(
            single_hash, "c7a7ec3cfdbe914a91e8d2236a0d42705b112ee000c015e3e0fd1de4609c12e1",
            "saved bytes hash"
        );
        assert_eq!(single_hash, digest(&eager), "eager saved bytes hash");
        assert_eq!(single_hash, digest(&batched), "batch saved bytes hash");
    });
}

#[test]
#[ignore = "daily"]
fn custom_entity_data_survives_eviction_with_lazy_uuids_and_unloaded_trees() {
    use horizon_client::{chunk::Chunk, entity_nbt::EntityData, world::PendingEntity};
    use horizon_core::{
        nbt::{Limits, parse_saved_snbt},
        position::ChunkPos,
    };
    use horizon_world::region::RegionFile;

    crate::game::region_teleport_tests::on_server_stack(|| {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.world_root = game.save.root.clone();
            game.world.chunks.clear();
            let key = (1, 0);
            game.world
                .chunks
                .insert(key, Arc::new(Chunk::empty(key.0, key.1)));
            // The orb gets its UUID at save. The pig defaults to an unloaded
            // chunk, so its original record stays with the source chunk.
            let (source, _) = parse_saved_snbt(
                "{Entities:[{id:'minecraft:experience_orb',Pos:[20.5d,64d,4.5d],data:{q:3,a:4}},{id:'minecraft:pig',data:{q:5,a:6}}]}"
            ).unwrap();
            let data = EntityData::capture(source.value(), source.order());
            let Some(Tag::List(entities)) = source.value().get("Entities") else {
                unreachable!()
            };
            let mut cursor = 0;
            let pending = entities
                .iter()
                .map(|tree| {
                    PendingEntity::with_data(tree.clone(), data.for_pending(tree, &mut cursor))
                })
                .collect();
            game.world.loaded_entities.push((key, pending));
            game.spawn_loaded_entities();
            assert_eq!(game.orbs.len(), 1);
            let chunk = game.world.chunks.remove(&key).unwrap();
            game.unload_entities(&[chunk]);
            game.save.flush().unwrap();

            let record = RegionFile::open(game.save.root.join("entities/r.0.0.mca"))
                .unwrap()
                .read(ChunkPos::new(1, 0))
                .unwrap()
                .unwrap();
            let raw = record
                .compression
                .decode(&record.compressed, Limits::saved().max_bytes)
                .unwrap();
            for expected in [
                b"\x0a\0\x04data\x03\0\x01q\0\0\0\x03\x03\0\x01a\0\0\0\x04\0",
                b"\x0a\0\x04data\x03\0\x01q\0\0\0\x05\x03\0\x01a\0\0\0\x06\0",
            ] {
                assert!(raw.windows(expected.len()).any(|bytes| bytes == expected));
            }
        });
    });
}
