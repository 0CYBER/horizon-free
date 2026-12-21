use super::*;
use std::collections::HashMap;

struct MemoryResolver {
    blocks: HashMap<u64, BlockMap>,
    biomes: HashMap<u64, NameMap>,
    fluids: HashMap<u64, NameMap>,
}

impl MemoryResolver {
    fn from_context(ctx: &BackendContext<'_>) -> Self {
        let snap = table_snapshots(ctx).unwrap();
        let mut blocks = HashMap::new();
        blocks.insert(snap.blocks.0, BlockMap::decode(&snap.blocks.1).unwrap());
        let mut biomes = HashMap::new();
        biomes.insert(snap.biomes.0, NameMap::decode(&snap.biomes.1).unwrap());
        let mut fluids = HashMap::new();
        fluids.insert(snap.fluids.0, NameMap::decode(&snap.fluids.1).unwrap());
        Self {
            blocks,
            biomes,
            fluids,
        }
    }
}

impl TableResolver for MemoryResolver {
    fn blocks(&self, hash: u64) -> io::Result<Option<BlockMap>> {
        Ok(self.blocks.get(&hash).cloned())
    }

    fn biomes(&self, hash: u64) -> io::Result<Option<NameMap>> {
        Ok(self.biomes.get(&hash).cloned())
    }

    fn fluids(&self, hash: u64) -> io::Result<Option<NameMap>> {
        Ok(self.fluids.get(&hash).cloned())
    }
}

fn registry_from_json(json: &[u8]) -> Assets {
    let (registry, _) = BlockRegistry::from_facts_json_bytes(json).unwrap();
    let count = registry.len();
    let mut flags = vec![(false, false, true, true); count];
    flags[0] = (true, false, false, false);
    Assets {
        registry: Box::leak(Box::new(registry)),
        properties: Properties::for_tests(&flags),
        material_states: [BlockStateId(0); 6],
        blocks_fluid_flow: Default::default(),
    }
}

fn biomes_from_names(names: &[&str]) -> Biomes {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data/minecraft/worldgen/biome");
    fs::create_dir_all(&path).unwrap();
    for name in names {
        fs::write(path.join(format!("{name}.json")), "{}").unwrap();
    }
    Biomes::load_for_server(&ResourceRoot::directory(dir.path().to_path_buf())).unwrap()
}

#[test]
fn remaps_blocks_biomes_and_ticks_across_reordered_and_extended_registries() {
    let ctx_a = context();
    let resolver = Arc::new(MemoryResolver::from_context(&ctx_a));

    // Write a base + delta pair under registry A (air=0, stone=1, chest=2, lever=3; plains, desert).
    // Populate several sections with non-uniform data so a single-section edit stays below
    // MAX_DELTA_PERCENT and produces a genuine SaveRecord::Delta.
    let mut delta_a = DeltaCodec::new(Codec::default());
    let mut chunk_a = chest_chunk();
    let plains_a = u32::from(ctx_a.biomes.id("minecraft:plains"));
    let desert_a = u32::from(ctx_a.biomes.id("minecraft:desert"));
    let mut rng = 0x1234_5678_9abc_def0u64;
    for si in 2..10 {
        let sec = Arc::make_mut(&mut chunk_a.sections[si]);
        for i in 0..4096 {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            sec.blocks.set(i, ((rng >> 32) as u32) % 4);
        }
    }
    {
        let sec = Arc::make_mut(&mut chunk_a.sections[0]);
        sec.blocks.set(1, 1); // stone
        sec.blocks.set(2, 3); // lever[powered=true]
        sec.biomes = PalettedContainer::new(BIOME_STRATEGY, plains_a);
        sec.biomes.set(0, desert_a);
    }
    let base_plan = delta_a.encode(&chunk_a, None, &ctx_a).unwrap();
    let SaveRecord::Full(base_bytes) = &base_plan.record else {
        panic!("expected full base");
    };
    let base_bytes = base_bytes.clone();
    delta_a.confirm_durable(base_plan);

    // Modify section 1 to produce a delta under A.
    {
        let sec = Arc::make_mut(&mut chunk_a.sections[1]);
        sec.blocks.set(5, 3); // lever[powered=true]
        sec.blocks.set(6, 1); // stone
        sec.biomes = PalettedContainer::new(BIOME_STRATEGY, desert_a);
    }
    let delta_plan = delta_a.encode(&chunk_a, None, &ctx_a).unwrap();
    let SaveRecord::Delta(delta_bytes) = &delta_plan.record else {
        panic!("expected delta");
    };
    let delta_bytes = delta_bytes.clone();
    delta_a.confirm_durable(delta_plan);

    // Registry B: different order AND extra block + extra biome.
    let assets_b = registry_from_json(
        br#"{"states":[
            ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
            ["minecraft:oak_planks",false,false,"",{"id":"minecraft:oak_planks"}],
            ["minecraft:lever",false,false,"",{"id":"minecraft:lever","properties":{"powered":"false"}}],
            ["minecraft:lever",false,false,"",{"id":"minecraft:lever","properties":{"powered":"true"}}],
            ["minecraft:chest",false,false,"",{"id":"minecraft:chest"}],
            ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}]
        ],"defaults":{"minecraft:air":0,"minecraft:oak_planks":1,"minecraft:lever":2,"minecraft:chest":4,"minecraft:stone":5}}"#,
    );
    let biomes_b = biomes_from_names(&["desert", "forest", "plains"]);
    let tables_b = SaveTables::new(&assets_b);
    let ctx_b = BackendContext {
        registry: assets_b.registry,
        biomes: &biomes_b,
        tables: Some(&tables_b),
        shape: LevelShape::OVERWORLD,
    };

    let mut delta_b = DeltaCodec::with_resolver(Codec::default(), resolver);
    let decoded = delta_b
        .decode_durable(&base_bytes, Some(&delta_bytes), &ctx_b)
        .unwrap();

    // Verify block states remapped to B's IDs: chest=4, stone=5, lever[powered=true]=3.
    assert_eq!(decoded.sections[0].blocks.get(0), 4);
    assert_eq!(decoded.sections[0].blocks.get(1), 5);
    assert_eq!(decoded.sections[0].blocks.get(2), 3);
    assert_eq!(decoded.sections[1].blocks.get(5), 3);
    assert_eq!(decoded.sections[1].blocks.get(6), 5);

    // Verify biomes remapped to B's IDs.
    let plains_b = u32::from(biomes_b.id("minecraft:plains"));
    let desert_b = u32::from(biomes_b.id("minecraft:desert"));
    assert_eq!(decoded.sections[0].biomes.get(0), desert_b);
    assert_eq!(decoded.sections[0].biomes.get(1), plains_b);
    assert_eq!(decoded.sections[1].biomes.get(0), desert_b);

    // Verify block tick for minecraft:stone (block_id 1 in A -> block_id 4 in B) remapped.
    let extras = decoded.saved.as_ref().unwrap();
    assert_eq!(extras.block_ticks.len(), 1);
    let exported_b = save::encode_with(
        &decoded,
        ctx_b.registry,
        ctx_b.biomes,
        ctx_b.tables,
        ctx_b.shape,
    );
    let Some(Tag::List(block_ticks)) = exported_b.tag.get("block_ticks") else {
        panic!("expected block_ticks list");
    };
    assert_eq!(block_ticks.len(), 1);
    assert_eq!(
        block_ticks[0].get("i"),
        Some(&Tag::String("minecraft:stone".into()))
    );
    assert_eq!(extras.fluid_ticks.len(), 1);
    assert_eq!(
        extras.fluid_ticks[0].kind.0,
        FluidKind::FlowingWater.tick_id()
    );

    // Saving a remapped chunk must produce a fresh Full base under B, never a cross-registry delta.
    let next = delta_b.encode(&decoded, None, &ctx_b).unwrap();
    assert!(matches!(next.record, SaveRecord::Full(_)));
}

#[test]
fn missing_entries_fail_only_when_referenced_by_the_chunk() {
    let ctx_a = context();
    let resolver = Arc::new(MemoryResolver::from_context(&ctx_a));
    let writer = ChunkCodec::new(Codec::None);

    // Chunk 1 uses only air, stone, chest, plains (no lever, no desert): still reads cleanly
    // under C even though lever and desert were removed from C!
    let mut clean_chunk = chest_chunk();
    let plains_a = u32::from(ctx_a.biomes.id("minecraft:plains"));
    for sec in &mut clean_chunk.sections {
        Arc::make_mut(sec).biomes = PalettedContainer::new(BIOME_STRATEGY, plains_a);
    }
    let clean_record = writer.encode_chunk(&clean_chunk, None, &ctx_a).unwrap();

    // Chunk 2 uses lever (block_id 3) and desert biome (removed in C): refused.
    let mut missing_block = clean_chunk.clone();
    Arc::make_mut(&mut missing_block.sections[0])
        .blocks
        .set(1, 3);
    let missing_block_record = writer.encode_chunk(&missing_block, None, &ctx_a).unwrap();

    let mut missing_biome = clean_chunk;
    let desert_a = u32::from(ctx_a.biomes.id("minecraft:desert"));
    Arc::make_mut(&mut missing_biome.sections[0]).biomes =
        PalettedContainer::new(BIOME_STRATEGY, desert_a);
    let missing_biome_record = writer.encode_chunk(&missing_biome, None, &ctx_a).unwrap();

    // Registry C lacks minecraft:lever and desert biome.
    let assets_c = registry_from_json(
        br#"{"states":[
            ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
            ["minecraft:chest",false,false,"",{"id":"minecraft:chest"}],
            ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}]
        ],"defaults":{"minecraft:air":0,"minecraft:chest":1,"minecraft:stone":2}}"#,
    );
    let biomes_c = biomes_from_names(&["plains"]);
    let tables_c = SaveTables::new(&assets_c);
    let ctx_c = BackendContext {
        registry: assets_c.registry,
        biomes: &biomes_c,
        tables: Some(&tables_c),
        shape: LevelShape::OVERWORLD,
    };

    let reader = ChunkCodec::with_resolver(Codec::None, resolver);
    let loaded = reader
        .decode_with_delta(&clean_record, None, &ctx_c)
        .unwrap();
    assert_eq!(loaded.sections[0].blocks.get(0), 1); // chest

    let Err(err) = reader.decode_with_delta(&missing_block_record, None, &ctx_c) else {
        panic!("expected error for chunk referencing removed block");
    };
    assert!(
        err.to_string().contains("block state table mismatch")
            && err.to_string().contains("minecraft:lever"),
        "{err}"
    );

    let Err(err) = reader.decode_with_delta(&missing_biome_record, None, &ctx_c) else {
        panic!("expected error for chunk referencing removed biome");
    };
    assert!(
        err.to_string().contains("biome table mismatch")
            && err.to_string().contains("minecraft:desert"),
        "{err}"
    );
}

#[test]
fn corrupt_or_missing_table_map_is_refused() {
    let ctx_a = context();
    let snap = table_snapshots(&ctx_a).unwrap();

    let mut bad_blocks = snap.blocks.1.clone();
    let last = bad_blocks.len() - 1;
    bad_blocks[last] ^= 0xff;
    assert!(BlockMap::decode(&bad_blocks).is_err());

    let mut bad_biomes = snap.biomes.1.clone();
    let last = bad_biomes.len() - 1;
    bad_biomes[last] ^= 0xff;
    assert!(NameMap::decode(&bad_biomes).is_err());

    let writer = ChunkCodec::new(Codec::None);
    let record = writer.encode_chunk(&chest_chunk(), None, &ctx_a).unwrap();

    let assets_b = registry_from_json(
        br#"{"states":[
            ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
            ["minecraft:chest",false,false,"",{"id":"minecraft:chest"}],
            ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}]
        ],"defaults":{"minecraft:air":0,"minecraft:chest":1,"minecraft:stone":2}}"#,
    );
    let ctx_b = BackendContext {
        registry: assets_b.registry,
        ..ctx_a
    };

    // Empty resolver cannot supply A's map -> refused with table mismatch.
    let empty = Arc::new(MemoryResolver {
        blocks: HashMap::new(),
        biomes: HashMap::new(),
        fluids: HashMap::new(),
    });
    let reader = ChunkCodec::with_resolver(Codec::None, empty);
    let Err(err) = reader.decode_with_delta(&record, None, &ctx_b) else {
        panic!("expected block state table mismatch error");
    };
    assert!(
        err.to_string().contains("block state table mismatch"),
        "{err}"
    );
}

#[test]
fn ignores_unused_stale_palette_entries_when_remapping() {
    let ctx_a = context();
    let resolver = Arc::new(MemoryResolver::from_context(&ctx_a));
    let writer = ChunkCodec::new(Codec::None);

    let mut chunk_a = chest_chunk();
    let plains_a = u32::from(ctx_a.biomes.id("minecraft:plains"));
    for sec in &mut chunk_a.sections {
        Arc::make_mut(sec).biomes = PalettedContainer::new(BIOME_STRATEGY, plains_a);
    }
    {
        let sec = Arc::make_mut(&mut chunk_a.sections[0]);
        // Place lever (3) then overwrite it back to stone (1): lever remains in the
        // resident indirect palette even though zero cells reference it.
        sec.blocks.set(1, 3);
        sec.blocks.set(1, 1);
        assert!(sec.blocks.palette().unwrap().contains(&3));
    }
    let record = writer.encode_chunk(&chunk_a, None, &ctx_a).unwrap();

    // Registry C lacks minecraft:lever.
    let assets_c = registry_from_json(
        br#"{"states":[
            ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
            ["minecraft:chest",false,false,"",{"id":"minecraft:chest"}],
            ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}]
        ],"defaults":{"minecraft:air":0,"minecraft:chest":1,"minecraft:stone":2}}"#,
    );
    let biomes_c = biomes_from_names(&["plains"]);
    let tables_c = SaveTables::new(&assets_c);
    let ctx_c = BackendContext {
        registry: assets_c.registry,
        biomes: &biomes_c,
        tables: Some(&tables_c),
        shape: LevelShape::OVERWORLD,
    };

    let reader = ChunkCodec::with_resolver(Codec::None, resolver);
    let loaded = reader.decode_with_delta(&record, None, &ctx_c).unwrap();
    assert_eq!(loaded.sections[0].blocks.get(0), 1); // chest
    assert_eq!(loaded.sections[0].blocks.get(1), 2); // stone
}

#[test]
fn remaps_global_palette_across_global_width_change() {
    use horizon_core::paletted::Strategy;

    // Build a synthetic 65,537-state BlockMap (17-bit global width) whose first 3 states
    // are air, stone, chest and the remaining 65,534 are mod states, and encode a native
    // record with a 17-bit global-palette section (1366 words) referencing only states 0..3.
    let wide_states: u32 = 65_537;
    let mut body = Vec::new();
    crate::native::put_varint(&mut body, wide_states);
    crate::native::put_varint(&mut body, 4); // 4 interned block names
    for name in [
        "minecraft:air",
        "minecraft:stone",
        "minecraft:chest",
        "mod:extra",
    ] {
        crate::native::put_varint(&mut body, name.len() as u32);
        body.extend_from_slice(name.as_bytes());
    }
    for id in 0..wide_states {
        let name_idx = id.min(3);
        crate::native::put_varint(&mut body, name_idx);
        crate::native::put_varint(&mut body, 0);
    }
    let wide_hash = xxhash_rust::xxh3::xxh3_64(&body);
    let mut map_bytes = Vec::with_capacity(24 + body.len());
    map_bytes.extend_from_slice(b"HZBLKMP1");
    map_bytes.extend_from_slice(&1u32.to_le_bytes());
    map_bytes.extend_from_slice(&wide_hash.to_le_bytes());
    map_bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
    map_bytes.extend_from_slice(&body);
    let wide_map = BlockMap::decode(&map_bytes).unwrap();
    assert_eq!(wide_map.state_count(), wide_states as usize);

    // Start from a valid native record under ctx_a and replace its header states/hash +
    // section 0's block container with a 17-bit global-palette container.
    let ctx_a = context();
    let writer = ChunkCodec::new(Codec::None);
    let base_chunk = chest_chunk();
    let template = writer.encode_chunk(&base_chunk, None, &ctx_a).unwrap();
    let raw = &template[1..template.len() - 8];

    // Reconstruct payload with 17-bit global-palette section 0 (all other sections uniform air).
    let mut payload = Vec::new();
    payload.extend_from_slice(&raw[..10]); // version, flags, x, z
    payload.extend_from_slice(&wide_states.to_le_bytes());
    payload.extend_from_slice(&raw[14..22]); // stamp
    payload.extend_from_slice(&0u32.to_le_bytes()); // tail placeholder
    payload.extend_from_slice(&raw[26..29]); // first, count
    payload.extend_from_slice(&wide_hash.to_le_bytes());
    payload.extend_from_slice(&raw[37..53]); // biome + fluid hashes

    let wide_strategy = Strategy::blocks(17);
    let mut values = vec![0u32; 4096];
    values[0] = 2; // chest
    values[1] = 1; // stone
    let mut words = vec![0u64; 1366];
    for (i, &v) in values.iter().enumerate() {
        let word = i / 3;
        let shift = (i % 3) * 17;
        words[word] |= u64::from(v) << shift;
    }
    let wide_container =
        PalettedContainer::from_wire(wide_strategy, 17, Vec::new(), words).unwrap();
    assert!(wide_container.is_global());
    let (bits, palette, wire_words) = wide_container.to_wire();
    assert_eq!(bits, 17);
    assert!(palette.is_empty());

    let plains_a = u32::from(ctx_a.biomes.id("minecraft:plains"));
    for si in 0..base_chunk.sections.len() {
        if si == 0 {
            payload.push(bits);
            crate::native::put_varint(&mut payload, 0);
            crate::native::put_varint(&mut payload, wire_words.len() as u32);
            for &w in wire_words.iter() {
                payload.extend_from_slice(&w.to_le_bytes());
            }
        } else {
            // Single-entry uniform air section
            payload.push(0);
            crate::native::put_varint(&mut payload, 1);
            crate::native::put_varint(&mut payload, 0);
            crate::native::put_varint(&mut payload, 0);
        }
        // Single-entry uniform plains biome
        payload.push(0);
        crate::native::put_varint(&mut payload, 1);
        crate::native::put_varint(&mut payload, plains_a);
        crate::native::put_varint(&mut payload, 0);
    }
    let tail_at = payload.len() as u32;
    payload[22..26].copy_from_slice(&tail_at.to_le_bytes());
    let orig_tail = u32::from_le_bytes(raw[22..26].try_into().unwrap()) as usize;
    payload.extend_from_slice(&raw[orig_tail..]);

    let mut frame = Vec::with_capacity(1 + payload.len() + 8);
    frame.push(0x40); // NATIVE_NONE
    frame.extend_from_slice(&payload);
    let checksum = xxhash_rust::xxh3::xxh3_64(&frame);
    frame.extend_from_slice(&checksum.to_le_bytes());

    let mut resolver = MemoryResolver::from_context(&ctx_a);
    resolver.blocks.insert(wide_hash, wide_map);

    // Decode into the active 16-bit block_strategy() registry (air=0, chest=1, stone=2).
    let assets_narrow = registry_from_json(
        br#"{"states":[
            ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
            ["minecraft:chest",false,false,"",{"id":"minecraft:chest"}],
            ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}]
        ],"defaults":{"minecraft:air":0,"minecraft:chest":1,"minecraft:stone":2}}"#,
    );
    let tables_narrow = SaveTables::new(&assets_narrow);
    let ctx_narrow = BackendContext {
        registry: assets_narrow.registry,
        biomes: ctx_a.biomes,
        tables: Some(&tables_narrow),
        shape: LevelShape::OVERWORLD,
    };

    let reader = ChunkCodec::with_resolver(Codec::None, Arc::new(resolver));
    let decoded = reader.decode_with_delta(&frame, None, &ctx_narrow).unwrap();
    assert_eq!(
        decoded.sections[0].blocks.strategy(),
        horizon_client_lib::chunk::block_strategy()
    );
    assert_eq!(decoded.sections[0].blocks.get(0), 1); // chest
    assert_eq!(decoded.sections[0].blocks.get(1), 2); // stone
    assert_eq!(decoded.sections[0].blocks.get(2), 0); // air
}

#[test]
fn delta_replacing_removed_block_section_remaps_cleanly_and_missing_property_is_refused() {
    let ctx_a = context();
    let resolver = Arc::new(MemoryResolver::from_context(&ctx_a));

    // Base has lever[powered=true] (3) in section 0, plus incompressible sections 2..10 so
    // replacing section 0 produces a delta.
    let mut delta_a = DeltaCodec::new(Codec::default());
    let mut chunk_a = chest_chunk();
    let plains_a = u32::from(ctx_a.biomes.id("minecraft:plains"));
    for sec in &mut chunk_a.sections {
        Arc::make_mut(sec).biomes = PalettedContainer::new(BIOME_STRATEGY, plains_a);
    }
    let mut rng = 0x9e37_79b9_7f4a_7c15u64;
    for si in 2..10 {
        let sec = Arc::make_mut(&mut chunk_a.sections[si]);
        for i in 0..4096 {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            sec.blocks.set(i, ((rng >> 32) as u32) % 3); // air, stone, chest only
        }
    }
    Arc::make_mut(&mut chunk_a.sections[0]).blocks.set(1, 3); // lever[powered=true]
    let base_plan = delta_a.encode(&chunk_a, None, &ctx_a).unwrap();
    let SaveRecord::Full(base_bytes) = &base_plan.record else {
        panic!("expected full base");
    };
    let base_bytes = base_bytes.clone();
    delta_a.confirm_durable(base_plan);

    // Delta replaces section 0 entirely without lever.
    {
        let sec = Arc::make_mut(&mut chunk_a.sections[0]);
        sec.blocks = PalettedContainer::new(sec.blocks.strategy(), 0);
        sec.blocks.set(0, 2); // chest
        sec.blocks.set(1, 1); // stone
    }
    let delta_plan = delta_a.encode(&chunk_a, None, &ctx_a).unwrap();
    let SaveRecord::Delta(delta_bytes) = &delta_plan.record else {
        panic!("expected delta");
    };
    let delta_bytes = delta_bytes.clone();
    delta_a.confirm_durable(delta_plan);

    // Registry D has lever[powered=false] only (powered=true removed!):
    // - Base alone must be refused rather than substituting powered=false.
    // - Base + delta (delta replaced section 0 with stone/chest) must decode cleanly.
    let assets_d = registry_from_json(
        br#"{"states":[
            ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
            ["minecraft:chest",false,false,"",{"id":"minecraft:chest"}],
            ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}],
            ["minecraft:lever",false,false,"",{"id":"minecraft:lever","properties":{"powered":"false"}}]
        ],"defaults":{"minecraft:air":0,"minecraft:chest":1,"minecraft:stone":2,"minecraft:lever":3}}"#,
    );
    let biomes_d = biomes_from_names(&["plains"]);
    let tables_d = SaveTables::new(&assets_d);
    let ctx_d = BackendContext {
        registry: assets_d.registry,
        biomes: &biomes_d,
        tables: Some(&tables_d),
        shape: LevelShape::OVERWORLD,
    };

    let reader = ChunkCodec::with_resolver(Codec::default(), resolver);
    let Err(err) = reader.decode_with_delta(&base_bytes, None, &ctx_d) else {
        panic!("expected exact state mismatch when lever[powered=true] is absent");
    };
    assert!(
        err.to_string().contains("minecraft:lever[powered=true]"),
        "{err}"
    );

    let decoded = reader
        .decode_with_delta(&base_bytes, Some(&delta_bytes), &ctx_d)
        .unwrap();
    assert_eq!(decoded.sections[0].blocks.get(0), 1); // chest
    assert_eq!(decoded.sections[0].blocks.get(1), 2); // stone
}
