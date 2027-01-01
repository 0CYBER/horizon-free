use super::*;
use crate::streaming::LodSampler;

/// A generator that must not be asked: every column is saved.
struct Unasked;
impl LodSampler for Unasked {
    fn sample(&mut self, _: i32, _: i32) -> Option<crate::lod::Surface> {
        panic!("a tile of saved chunks needs no generator")
    }
    fn grid(&mut self, _: i32, _: i32, _: i32, _: usize) -> Vec<crate::lod::Column> {
        panic!("a tile of saved chunks needs no generator")
    }
}

/// A generator that answers every chunk asked for in detail with
/// columns of nothing.
#[derive(Default)]
struct Empty(Vec<(i32, i32)>);
impl LodSampler for Empty {
    fn sample(&mut self, _: i32, _: i32) -> Option<crate::lod::Surface> {
        None
    }
    fn request_detail(&mut self, chunks: &[(i32, i32)], _: [i32; 2]) {
        self.0.extend_from_slice(chunks);
    }
    fn drain_details(&mut self) -> Vec<crate::streaming::LodDetail> {
        let empty: LodSurfaces = Arc::new(std::array::from_fn(|_| Default::default()));
        self.0.drain(..).map(|key| (key, empty.clone())).collect()
    }
}

/// The test resources, a save in a fresh folder named `name`, and a
/// chunk at 0 0 of stone at y 60, with a tower up to y 199 at 3 5 when
/// `tower`.
fn fixture(
    name: &str,
) -> Option<(
    crate::assets::Assets,
    Biomes,
    PathBuf,
    Arc<SaveDir>,
    impl Fn(&crate::assets::Assets, &Biomes, bool) -> NamedTag,
)> {
    let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES")?);
    let assets = crate::assets::Assets::load(&root).expect("assets");
    let biomes = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
        root.clone(),
    ))
    .expect("biomes");
    let chunk = |assets: &crate::assets::Assets, biomes: &Biomes, tower: bool| {
        let stone = assets.registry.default_state("minecraft:stone").unwrap();
        let mut chunk = Chunk::empty(0, 0);
        for i in 0..256i32 {
            chunk.set(i & 15, 60, i >> 4, stone.0);
        }
        if tower {
            for y in 61..200 {
                chunk.set(3, y, 5, stone.0);
            }
        }
        chunk.lit = true;
        encode(&chunk, &assets.registry, biomes)
    };
    let dir = std::env::temp_dir().join(format!("horizon-far-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let save = Arc::new(SaveDir::new(dir.clone(), LevelShape::OVERWORLD));
    Some((assets, biomes, dir, save, chunk))
}

fn sampler(
    assets: crate::assets::Assets,
    biomes: Biomes,
    dir: &Path,
    save: &Arc<SaveDir>,
    inner: Box<dyn LodSampler>,
) -> SavedLodSampler<crate::testgen::TestTerrain> {
    let terrain = Arc::new(crate::testgen::TestTerrain::new(&assets.registry, &biomes).unwrap());
    SavedLodSampler {
        stop: Arc::default(),
        seen: save.far_changes().end(),
        generator: Arc::new(Persistent {
            inner: terrain,
            save: save.clone(),
            registry: Arc::new(assets),
            biomes: Arc::new(biomes),
        }),
        inner,
        cache: Default::default(),
        details: Vec::new(),
        approximate: false,
        max_saved_stride: SAVED_LOD_STRIDE,
        generated: Arc::new(crate::lod::cache::DiskCache::new(dir.join("far"), 1)),
        bake: None,
    }
}

fn assert_pending_detail_sees_tower(
    mut sampler: impl LodSampler,
    save: Arc<SaveDir>,
    dir: PathBuf,
    tower: NamedTag,
) {
    sampler.request_detail(&[(0, 0)], [0, 0]);
    save.write_records("region", vec![((0, 0), Some(tower))], false)
        .unwrap();
    let details = sampler.drain_details();
    assert_eq!(details.len(), 1);
    let top = details[0].1[5 * 16 + 3].surface.map(|s| s.height);
    assert_eq!(top, Some(200));
    save.flush().unwrap();
    drop(sampler);
    drop(save);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_chunk_saved_while_it_is_generated_in_detail_answers_as_saved() {
    let Some((assets, biomes, dir, save, chunk)) = fixture("detail") else {
        return;
    };
    let tower = chunk(&assets, &biomes, true);
    let sampler = sampler(assets, biomes, &dir, &save, Box::<Empty>::default());
    // Not saved when asked for: the generator makes it.
    assert_pending_detail_sees_tower(sampler, save, dir, tower);
}

#[test]
fn a_stopped_sampler_reads_no_more_chunks() {
    let Some((assets, biomes, dir, save, chunk)) = fixture("stop") else {
        return;
    };
    let flat = chunk(&assets, &biomes, false);
    save.write_records("region", vec![((0, 0), Some(flat))], true)
        .unwrap();
    let mut sampler = sampler(assets, biomes, &dir, &save, Box::new(Unasked));
    let stop = Arc::new(AtomicBool::new(false));
    sampler.set_stop(&stop);
    sampler.request_detail(&[(0, 0)], [0, 0]);
    assert_eq!(sampler.drain_details().len(), 1);
    stop.store(true, Ordering::Relaxed);
    sampler.request_detail(&[(0, 0)], [0, 0]);
    assert!(sampler.drain_details().is_empty());
    save.flush().unwrap();
    drop(sampler);
    drop(save);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_detail_waiting_while_its_chunk_is_saved_again_is_read_again() {
    let Some((assets, biomes, dir, save, chunk)) = fixture("detail-again") else {
        return;
    };
    let (flat, tower) = (
        chunk(&assets, &biomes, false),
        chunk(&assets, &biomes, true),
    );
    save.write_records("region", vec![((0, 0), Some(flat))], true)
        .unwrap();
    let sampler = sampler(assets, biomes, &dir, &save, Box::new(Unasked));
    // Saved when asked for: its detail waits, read from the save.
    assert_pending_detail_sees_tower(sampler, save, dir, tower);
}

#[test]
fn a_saved_tile_skips_the_generator_and_shows_a_build_once_saved() {
    let Some((assets, biomes, dir, save, chunk)) = fixture("lod") else {
        return;
    };
    let (flat, tower) = (
        chunk(&assets, &biomes, false),
        chunk(&assets, &biomes, true),
    );
    save.write_records("region", vec![((0, 0), Some(flat))], true)
        .unwrap();
    let mut sampler = sampler(assets, biomes, &dir, &save, Box::new(Unasked));
    let height = |columns: &[crate::lod::Column], i: usize| columns[i].surface.unwrap().height;
    let before = sampler.grid(0, 0, 1, 16);
    assert_eq!(height(&before, 5 * 16 + 3), 61);
    // Built on and saved: the next tile shows it, past the decoded
    // chunks kept by the sampler and by the save.
    save.write_records("region", vec![((0, 0), Some(tower))], false)
        .unwrap();
    let after = sampler.grid(0, 0, 1, 16);
    assert_eq!(height(&after, 5 * 16 + 3), 200);
    assert_eq!(after[0], before[0]);
    save.flush().unwrap();
    drop(sampler);
    drop(save);
    let _ = fs::remove_dir_all(&dir);
}

/// A resting sampler lets go of the chunks it read, and reads the same again.
#[test]
fn a_resting_sampler_keeps_no_chunks() {
    let Some((assets, biomes, dir, save, chunk)) = fixture("rest") else {
        return;
    };
    let tower = chunk(&assets, &biomes, true);
    save.write_records("region", vec![((0, 0), Some(tower))], true)
        .unwrap();
    let mut sampler = sampler(assets, biomes, &dir, &save, Box::new(Unasked));
    let before = sampler.grid(0, 0, 1, 16);
    let Some(SavedFar::Columns(columns)) = sampler.cache[0].1.as_ref() else {
        panic!("a tile of one block a column reads the whole chunk")
    };
    let kept = Arc::downgrade(columns);
    save.clear_lod_caches();
    assert!(kept.upgrade().is_some(), "the sampler alone holds it");
    sampler.rest();
    assert!(kept.upgrade().is_none());
    assert!(sampler.grid(0, 0, 1, 16) == before);
    save.flush().unwrap();
    drop(sampler);
    drop(save);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prune_expired_lod_decoded_evicts_expired_cleans_stale_order_and_shrinks() {
    let dir = std::env::temp_dir().join(format!("horizon-far-prune-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let save = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);

    let empty: LodSurfaces = Arc::new(std::array::from_fn(|_| Default::default()));
    let expired_at = std::time::Instant::now()
        .checked_sub(LOD_DECODED_TTL + std::time::Duration::from_secs(5))
        .expect("system uptime exceeds LOD_DECODED_TTL + 5s");
    let fresh_at = std::time::Instant::now();

    let (chunks_cap_before, order_cap_before) = {
        let mut decoded = save.lod_decoded.lock().unwrap();
        for i in 0..200 {
            let key = (i, 0);
            decoded
                .chunks
                .insert(key, (expired_at, SavedFar::Columns(empty.clone())));
            decoded.order.push_back(key);
        }
        for i in 0..4 {
            let key = (1000 + i, 0);
            decoded
                .chunks
                .insert(key, (fresh_at, SavedFar::Columns(empty.clone())));
            decoded.order.push_back(key);
        }
        (decoded.chunks.capacity(), decoded.order.capacity())
    };

    // Simulate `far_saved` removing two fresh keys from `chunks` without touching `order`.
    save.far_saved([(1000, 0), (1001, 0)].into_iter());
    assert_eq!(save.lod_decoded.lock().unwrap().order.len(), 204);

    assert!(save.prune_expired_lod_decoded());
    {
        let decoded = save.lod_decoded.lock().unwrap();
        assert_eq!(decoded.chunks.len(), 2);
        assert!(decoded.chunks.contains_key(&(1002, 0)));
        assert!(decoded.chunks.contains_key(&(1003, 0)));
        assert_eq!(decoded.order.len(), 2);
        assert!(decoded.order.iter().all(|k| decoded.chunks.contains_key(k)));
        assert!(decoded.chunks.capacity() < chunks_cap_before);
        assert!(decoded.order.capacity() < order_cap_before);
    }

    // Clearing empties and shrinks `lod_decoded` completely.
    save.clear_lod_caches();
    {
        let decoded = save.lod_decoded.lock().unwrap();
        assert!(decoded.chunks.is_empty());
        assert!(decoded.order.is_empty());
        assert_eq!(decoded.chunks.capacity(), 0);
        assert_eq!(decoded.order.capacity(), 0);
    }
    assert!(!save.prune_expired_lod_decoded());

    drop(save);
    let _ = fs::remove_dir_all(&dir);
}

fn lod_test_registry_and_props() -> (BlockRegistry, crate::assets::Properties, Biomes) {
    let mut defaults = String::from("{");
    let mut states = String::from("[");
    let mut prop_rows = Vec::new();
    let named = [
        ("minecraft:air", true, false, false, false),
        ("minecraft:stone", false, false, true, true),
        ("minecraft:water", false, true, false, false),
        ("minecraft:lava", false, true, false, false),
        ("minecraft:seagrass", false, true, false, false),
        ("minecraft:chorus_plant", false, false, false, false),
        ("minecraft:chorus_flower", false, false, false, false),
        ("minecraft:poppy", false, false, false, false),
    ];
    for (i, &(name, air, fluid, motion, no_leaves)) in named.iter().enumerate() {
        if i > 0 {
            defaults.push(',');
            states.push(',');
        }
        defaults.push_str(&format!("\"{name}\":{i}"));
        let short = name.strip_prefix("minecraft:").unwrap_or(name);
        states.push_str(&format!("[\"{name}\",{air},false,\"{short}\",\"{name}\"]"));
        prop_rows.push((air, fluid, motion, no_leaves));
    }
    // Add enough extra solid blocks to exercise the direct/global block palette (>256 states).
    for extra in 0..270 {
        let id = named.len() + extra;
        let name = format!("test:block_{extra}");
        defaults.push_str(&format!(",\"{name}\":{id}"));
        states.push_str(&format!(
            ",[\"{name}\",false,false,\"block_{extra}\",\"{name}\"]"
        ));
        prop_rows.push((false, false, true, true));
    }
    let snow = named.len() + 270;
    defaults.push_str(&format!(",\"minecraft:snow\":{snow}"));
    states.push_str(r#",["minecraft:snow",false,false,"snow","minecraft:snow"]"#);
    prop_rows.push((false, false, false, true));
    defaults.push('}');
    states.push(']');
    let facts = format!("{{\"defaults\":{defaults},\"states\":{states}}}");
    let registry = BlockRegistry::from_facts_json(facts.as_bytes()).unwrap();
    let properties = crate::assets::Properties::for_tests(&prop_rows);

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("data/minecraft/worldgen/biome");
    fs::create_dir_all(&path).unwrap();
    for biome in ["plains", "desert", "the_end"] {
        fs::write(
            path.join(format!("{biome}.json")),
            br#"{"effects":{"water_color":0}}"#,
        )
        .unwrap();
    }
    let resources =
        horizon_assets::resource_source::ResourceRoot::directory(root.path().to_path_buf());
    let biomes = Biomes::load_for_server(&resources).unwrap();
    (registry, properties, biomes)
}

/// Both decoders mark the block a snow layer lies on, also with the layer
/// in a section of nothing else, and not one with the snow somewhere below.
#[test]
fn saved_snow_layers_mark_the_top_block() {
    let (registry, properties, biomes) = lod_test_registry_and_props();
    let snow = registry.default_state("minecraft:snow").unwrap().0;
    let mut chunk = Chunk::empty(0, 0);
    for (x, y, layer) in [(0, 70, 71), (1, 79, 80), (2, 70, 60)] {
        chunk.set(x, y, 0, 1);
        chunk.set(x, layer, 0, snow);
    }
    let shape = LevelShape::OVERWORLD;
    let direct = decode_chunk_lod_surfaces_with(&chunk, &registry, &properties, &biomes, shape);
    let nbt = decode_lod_surfaces_with(
        &encode_with(&chunk, &registry, &biomes, None, shape),
        &registry,
        &properties,
        &biomes,
        shape.column(),
        shape.sky_light,
    )
    .unwrap();
    for columns in [direct, nbt] {
        let marked = [0, 1, 2].map(|x| {
            let [span] = columns[x].spans[..] else {
                panic!("column {x}: {:?}", columns[x].spans)
            };
            (span.max, span.light & crate::lod::SNOW_ON_TOP != 0)
        });
        assert_eq!(marked, [(71, true), (80, true), (71, false)]);
    }
}

#[test]
fn direct_chunk_lod_surfaces_match_nbt_decode_across_dimensions_and_palettes() {
    let (registry, properties, biomes) = lod_test_registry_and_props();
    let plains = u32::from(biomes.id("minecraft:plains"));
    let desert = u32::from(biomes.id("minecraft:desert"));
    let the_end = u32::from(biomes.id("minecraft:the_end"));

    // Overworld lit chunk: uniform solid section, paletted mixed section (water + seagrass +
    // overhang + ignored poppy + unknown block state), global-palette section, quart +
    // per-block + placeholder biomes, and varying sky/block light.
    let mut overworld = Chunk::empty(2, -3);
    overworld.lit = true;
    // Uniform stone section at y = -64..-48 (section 0).
    {
        let s0 = Arc::make_mut(&mut overworld.sections[0]);
        s0.blocks = PalettedContainer::new(block_strategy(), 1);
        s0.biomes = PalettedContainer::new(BIOME_STRATEGY, desert);
        s0.light = Light::Uniform(0x04);
    }
    // Paletted section at y = 0..16 (section 4) with water, seagrass, overhang, poppy, unknown id.
    for z in 0..16 {
        for x in 0..16 {
            overworld.set(x, 0, z, 1); // stone floor
        }
    }
    overworld.set(1, 1, 1, 2); // water
    overworld.set(1, 2, 1, 4); // seagrass -> mapped to water surface
    overworld.set(2, 1, 2, 7); // poppy -> ignored
    overworld.set(3, 5, 3, 1); // floating stone overhang
    overworld.set(4, 2, 4, 9999); // unknown block state -> ignored like air
    let mut block_biomes = [plains; 4096];
    block_biomes[0] = desert;
    block_biomes[256 + 16 + 1] = 999; // out-of-range placeholder -> plains fallback
    let mut section_light = [0xA0u8; 4096];
    section_light[0] = 0x3C;
    section_light[5 * 256 + 3 * 16 + 3] = 0xF7;
    {
        let s4 = Arc::make_mut(&mut overworld.sections[4]);
        s4.biomes = PalettedContainer::from_values(BLOCK_BIOME_STRATEGY, &block_biomes);
        s4.light = Light::from_slice(&section_light);
    }

    // Global-palette section at y = 16..32 (section 5): >256 distinct block states in z >= 8
    // so columns at z < 5 expose their section-4 surfaces directly.
    let mut global_blocks = [0u32; 4096];
    let mut next_state = 8u32;
    for ly in 0..3usize {
        let z_end = if ly < 2 { 16 } else { 9 };
        for z in 8..z_end {
            for x in 0..16 {
                global_blocks[ly * 256 + z * 16 + x] = next_state;
                next_state += 1;
            }
        }
    }
    let mut quart_biomes = [plains; 64];
    quart_biomes[2 * 4] = desert; // quart (x=0..4, ly=0..4, z=8..12)
    {
        let s5 = Arc::make_mut(&mut overworld.sections[5]);
        s5.blocks = PalettedContainer::from_values(block_strategy(), &global_blocks);
        assert!(s5.blocks.is_global());
        s5.biomes = PalettedContainer::from_values(BIOME_STRATEGY, &quart_biomes);
    }

    let plains_id = biomes.id("minecraft:plains");
    let desert_id = biomes.id("minecraft:desert");
    let the_end_id = biomes.id("minecraft:the_end");
    let stone = BlockStateId(1);
    let water_id = BlockStateId(2);
    let lava = BlockStateId(3);
    let chorus_plant = BlockStateId(5);
    let chorus_flower = BlockStateId(6);

    for (lit, shape) in [
        (true, LevelShape::OVERWORLD),
        (false, LevelShape::OVERWORLD),
    ] {
        let mut chunk = overworld.clone();
        chunk.lit = lit;
        let direct = decode_chunk_lod_surfaces_with(&chunk, &registry, &properties, &biomes, shape);
        let encoded = encode_with(&chunk, &registry, &biomes, None, shape);
        let via_nbt = decode_lod_surfaces_with(
            &encoded,
            &registry,
            &properties,
            &biomes,
            shape.column(),
            shape.sky_light,
        )
        .expect("nbt decode");
        assert_eq!(direct, via_nbt, "overworld mismatch (lit={lit})");

        // Independent expectations for key Overworld columns (not derived from `via_nbt`).
        // Section 0 (y=-64..-48) has uniform stone + Light::Uniform(0x04) (block=4, sky=0),
        // while section 1 above has default Light::Uniform(0xF0) (sky=15). When lit, y=-49
        // catches sky=15 from section 1, splitting section 0 into [-64..-49] (0x4000) and
        // [-49..-48] (0x40F0); when unlit, all sky is 15 and block is 0 (0x00F0) so it merges.
        let s0_spans = if lit { 2 } else { 1 };

        // (0, 0): stone floor at y=0 (block biome desert) over section 0 (uniform desert).
        let col00 = &direct[0];
        assert_eq!(
            col00.surface,
            Some(crate::lod::Surface {
                height: 1,
                state: stone,
                water: None,
                biome: desert_id,
            })
        );
        assert_eq!(col00.spans.len(), s0_spans + 1);
        if lit {
            assert_eq!(
                (
                    col00.spans[0].min,
                    col00.spans[0].max,
                    col00.spans[0].state,
                    col00.spans[0].biome,
                    col00.spans[0].light
                ),
                (-64, -49, stone, desert_id, 0x4000)
            );
            assert_eq!(
                (
                    col00.spans[1].min,
                    col00.spans[1].max,
                    col00.spans[1].state,
                    col00.spans[1].biome,
                    col00.spans[1].light
                ),
                (-49, -48, stone, desert_id, 0x40F0)
            );
            assert_eq!(
                (
                    col00.spans[2].min,
                    col00.spans[2].max,
                    col00.spans[2].state,
                    col00.spans[2].biome,
                    col00.spans[2].light
                ),
                // Section 4 at (0,0,0) has 0x3C (sky=3, block=12) and neighbors 0xA0 (sky=10);
                // below is section 3 with default sky=15 -> packed max (block=12, sky=15) = 0xC0F0.
                (0, 1, stone, desert_id, 0xC0F0)
            );
        } else {
            assert_eq!(
                (
                    col00.spans[0].min,
                    col00.spans[0].max,
                    col00.spans[0].state,
                    col00.spans[0].biome,
                    col00.spans[0].light
                ),
                (-64, -48, stone, desert_id, 0x00F0)
            );
            assert_eq!(
                (
                    col00.spans[1].min,
                    col00.spans[1].max,
                    col00.spans[1].state,
                    col00.spans[1].biome,
                    col00.spans[1].light
                ),
                (0, 1, stone, desert_id, 0x00F0)
            );
        }

        // (0, 8): global-palette blocks at y=16 (8), y=17 (136), y=18 (264) with quart biome desert.
        let col08 = &direct[8 * 16];
        assert_eq!(
            col08.surface,
            Some(crate::lod::Surface {
                height: 19,
                state: BlockStateId(264),
                water: None,
                biome: desert_id,
            })
        );
        assert_eq!(col08.spans.len(), s0_spans + 4);
        assert_eq!(
            (
                col08.spans[s0_spans + 1].min,
                col08.spans[s0_spans + 1].max,
                col08.spans[s0_spans + 1].state,
                col08.spans[s0_spans + 1].biome
            ),
            (16, 17, BlockStateId(8), desert_id)
        );
        assert_eq!(
            (
                col08.spans[s0_spans + 2].min,
                col08.spans[s0_spans + 2].max,
                col08.spans[s0_spans + 2].state,
                col08.spans[s0_spans + 2].biome
            ),
            (17, 18, BlockStateId(136), desert_id)
        );
        assert_eq!(
            (
                col08.spans[s0_spans + 3].min,
                col08.spans[s0_spans + 3].max,
                col08.spans[s0_spans + 3].state,
                col08.spans[s0_spans + 3].biome
            ),
            (18, 19, BlockStateId(264), desert_id)
        );

        // (1, 1): seagrass at y=2 converts to water surface at height 3, water at y=1 has
        // placeholder biome 999 -> plains fallback, solid stone surface at y=0 (height 1).
        let col11 = &direct[16 + 1];
        assert_eq!(
            col11.surface,
            Some(crate::lod::Surface {
                height: 1,
                state: stone,
                water: Some((3, water_id)),
                biome: plains_id,
            })
        );
        assert_eq!(col11.spans.len(), s0_spans + 2);
        assert_eq!(
            (
                col11.spans[s0_spans].min,
                col11.spans[s0_spans].max,
                col11.spans[s0_spans].state
            ),
            (0, 1, stone)
        );
        assert_eq!(
            (
                col11.spans[s0_spans + 1].min,
                col11.spans[s0_spans + 1].max,
                col11.spans[s0_spans + 1].state,
                col11.spans[s0_spans + 1].biome
            ),
            (1, 3, water_id, plains_id)
        );

        // (2, 2): poppy at y=1 is ignored; surface is stone at y=0 (height 1).
        let col22 = &direct[2 * 16 + 2];
        assert_eq!(
            col22.surface,
            Some(crate::lod::Surface {
                height: 1,
                state: stone,
                water: None,
                biome: plains_id,
            })
        );
        assert_eq!(col22.spans.len(), s0_spans + 1);

        // (3, 3): floating stone overhang at y=5 (height 6) above stone floor at y=0.
        let col33 = &direct[3 * 16 + 3];
        assert_eq!(
            col33.surface,
            Some(crate::lod::Surface {
                height: 6,
                state: stone,
                water: None,
                biome: plains_id,
            })
        );
        assert_eq!(col33.spans.len(), s0_spans + 2);
        assert_eq!(
            (col33.spans[s0_spans + 1].min, col33.spans[s0_spans + 1].max),
            (5, 6)
        );

        // (4, 4): unknown block id 9999 at y=2 is ignored like air.
        let col44 = &direct[4 * 16 + 4];
        assert_eq!(
            col44.surface,
            Some(crate::lod::Surface {
                height: 1,
                state: stone,
                water: None,
                biome: plains_id,
            })
        );
        assert_eq!(col44.spans.len(), s0_spans + 1);
    }

    // Nether (no sky light, lava + block light, plus padding sections outside 0..256 ignored).
    let mut nether = Chunk::with_layout(0, 0, LevelShape::NETHER.column());
    nether.lit = true;
    nether.set(4, 31, 4, 3); // lava
    nether.set(4, 30, 4, 1); // stone beneath lava
    // Put blocks & non-default light in padding sections outside Nether's 0..256 build height
    // (y=-16 in section -1 and y=256 in section 16) to verify `shape.has_section` filtering.
    nether.set(4, 256, 4, 1);
    nether.set(4, -16, 4, 1);
    Arc::make_mut(&mut nether.sections[20]).light = Light::Uniform(0xFF);
    Arc::make_mut(&mut nether.sections[3]).light = Light::Uniform(0xFF);
    let mut nether_light = [0x0Fu8; 4096];
    nether_light[15 * 256 + 4 * 16 + 4] = 0x0E;
    {
        let s5 = Arc::make_mut(&mut nether.sections[5]);
        s5.biomes = PalettedContainer::new(BIOME_STRATEGY, plains);
        s5.light = Light::from_slice(&nether_light);
    }
    let direct_nether = decode_chunk_lod_surfaces_with(
        &nether,
        &registry,
        &properties,
        &biomes,
        LevelShape::NETHER,
    );
    let nbt_nether = decode_lod_surfaces_with(
        &encode_with(&nether, &registry, &biomes, None, LevelShape::NETHER),
        &registry,
        &properties,
        &biomes,
        LevelShape::NETHER.column(),
        LevelShape::NETHER.sky_light,
    )
    .unwrap();
    assert_eq!(direct_nether, nbt_nether);
    let nether_col = &direct_nether[4 * 16 + 4];
    assert_eq!(
        nether_col.surface,
        Some(crate::lod::Surface {
            height: 31,
            state: stone,
            water: Some((32, lava)),
            biome: plains_id,
        })
    );
    assert_eq!(nether_col.spans.len(), 2);
    assert_eq!((nether_col.spans[0].min, nether_col.spans[0].max), (30, 31));
    assert_eq!((nether_col.spans[1].min, nether_col.spans[1].max), (31, 32));
    // Lava at y=31 has block light 14 surrounded by 15 in section 1, and no sky light -> 0xF000.
    assert_eq!(nether_col.spans[1].light, 0xF000);

    // End (chorus plant & flower, plus out-of-build-height padding section ignored).
    let mut end = Chunk::with_layout(0, 0, LevelShape::END.column());
    end.lit = true;
    Arc::make_mut(&mut end.sections[7]).biomes = PalettedContainer::new(BIOME_STRATEGY, the_end);
    end.set(7, 60, 7, 1);
    end.set(7, 61, 7, 5); // chorus_plant
    end.set(7, 62, 7, 6); // chorus_flower
    end.set(7, 256, 7, 1); // padding section above build height: must be ignored
    let direct_end =
        decode_chunk_lod_surfaces_with(&end, &registry, &properties, &biomes, LevelShape::END);
    let nbt_end = decode_lod_surfaces_with(
        &encode_with(&end, &registry, &biomes, None, LevelShape::END),
        &registry,
        &properties,
        &biomes,
        LevelShape::END.column(),
        LevelShape::END.sky_light,
    )
    .unwrap();
    assert_eq!(direct_end, nbt_end);
    let end_col = &direct_end[7 * 16 + 7];
    assert_eq!(
        end_col.surface,
        Some(crate::lod::Surface {
            height: 63,
            state: chorus_flower,
            water: None,
            biome: the_end_id,
        })
    );
    assert_eq!(end_col.spans.len(), 3);
    assert_eq!(
        (
            end_col.spans[0].min,
            end_col.spans[0].max,
            end_col.spans[0].state
        ),
        (60, 61, stone)
    );
    assert_eq!(
        (
            end_col.spans[1].min,
            end_col.spans[1].max,
            end_col.spans[1].state
        ),
        (61, 62, chorus_plant)
    );
    assert_eq!(
        (
            end_col.spans[2].min,
            end_col.spans[2].max,
            end_col.spans[2].state
        ),
        (62, 63, chorus_flower)
    );
}

/// A stub generator that returns a recognizable marker column for any
/// unsaved / bypassed cell, without touching disk or worldgen.
struct Marker(BlockStateId);
impl LodSampler for Marker {
    fn fork(&self) -> Option<Box<dyn LodSampler>> {
        Some(Box::new(Marker(self.0)))
    }
    fn sample(&mut self, _: i32, _: i32) -> Option<crate::lod::Surface> {
        None
    }
    fn grid(&mut self, _: i32, _: i32, _: i32, side: usize) -> Vec<crate::lod::Column> {
        let mut col = crate::lod::Column::default();
        col.spans.push(crate::lod::Span {
            min: -64,
            max: 50,
            state: self.0,
            biome: 0,
            light: 240,
        });
        vec![col; side * side]
    }
    fn reduced_column(&mut self, _: i32, _: i32, _: i32) -> crate::lod::Column {
        self.grid(0, 0, 1, 1).pop().unwrap()
    }
}

/// Minimal in-memory `ChunkGenerator` for `SavedLodSampler` tests.
struct StubGen;
impl ChunkGenerator for StubGen {
    type Worker = ();
    fn worker(&self) -> Self::Worker {}
    fn proto(&self, _: &mut Self::Worker, _: i32, _: i32) -> Box<dyn std::any::Any + Send> {
        unreachable!("stub generator is never called for chunks")
    }
    fn finish(&self, _: Box<dyn std::any::Any + Send>) -> Chunk {
        unreachable!("stub generator is never called for chunks")
    }
    fn lod_sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
        Box::new(Marker(BlockStateId(7)))
    }
}

#[test]
fn coarse_saved_strides_32_and_64_preserve_builds_invalidate_and_respect_caps() {
    let (registry, properties, biomes) = lod_test_registry_and_props();
    let stone = registry.default_state("minecraft:stone").unwrap();
    let marker = BlockStateId(7); // minecraft:poppy, used only by Marker
    let assets = Arc::new(crate::assets::Assets {
        registry,
        properties,
        material_states: [BlockStateId(0); 6],
        blocks_fluid_flow: Default::default(),
    });
    let dir =
        std::env::temp_dir().join(format!("horizon-far-coarse-strides-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let save = Arc::new(SaveDir::new(dir.clone(), LevelShape::OVERWORLD));
    save.keep_far_summaries(&assets, &biomes);

    let make_chunk = |cx: i32, cz: i32, tower_top: Option<i32>| {
        let mut chunk = Chunk::empty(cx, cz);
        for z in 0..16 {
            for x in 0..16 {
                for y in -64..=60 {
                    chunk.set(x, y, z, stone.0);
                }
            }
        }
        if let Some(top) = tower_top {
            for y in 61..top {
                chunk.set(3, y, 5, stone.0);
            }
        }
        chunk.lit = true;
        encode_with(
            &chunk,
            &assets.registry,
            &biomes,
            None,
            LevelShape::OVERWORLD,
        )
    };

    // Write a full 4x4 chunk block (0..4, 0..4) covering one stride-64 cell
    // and four stride-32 cells, with a tower at (0, 0).
    let mut records = Vec::new();
    for cz in 0..4 {
        for cx in 0..4 {
            let top = (cx == 0 && cz == 0).then_some(180);
            records.push(((cx, cz), Some(make_chunk(cx, cz, top))));
        }
    }
    save.write_records("region", records, true).unwrap();

    let mut sampler = SavedLodSampler {
        stop: Arc::default(),
        seen: save.far_changes().end(),
        generator: Arc::new(Persistent {
            inner: Arc::new(StubGen),
            save: save.clone(),
            registry: assets.clone(),
            biomes: Arc::new(biomes.clone()),
        }),
        inner: Box::new(Marker(marker)),
        cache: Default::default(),
        details: Vec::new(),
        approximate: false,
        max_saved_stride: SAVED_LOD_STRIDE,
        generated: Arc::new(crate::lod::cache::DiskCache::new(dir.join("far"), 1)),
        bake: None,
    };

    // Pre-seed a sentinel entry in `lod_decoded` to verify coarse scans do not evict it.
    let sentinel = (999, 999);
    {
        let empty: LodSurfaces = Arc::new(std::array::from_fn(|_| Default::default()));
        let mut decoded = save.lod_decoded.lock().unwrap();
        decoded.chunks.insert(
            sentinel,
            (std::time::Instant::now(), SavedFar::Columns(empty)),
        );
        decoded.order.push_back(sentinel);
    }

    // stride = 32 (2x2 chunks): cell (0, 0) keeps the tower up to 180; cell (32, 0) is flat 61.
    let s32 = sampler.grid(0, 0, 32, 2);
    assert_eq!(s32[0].spans.last().unwrap().max, 180);
    assert_eq!(s32[1].spans.last().unwrap().max, 61);
    assert_ne!(s32[0].spans.last().unwrap().state, marker);

    // A save at work on the region hides nothing: the tower stays, not the generator's terrain.
    let busy = super::super::far_regions::writing(&save.regions, (0, 0));
    assert_eq!(sampler.grid(0, 0, 32, 1)[0].spans.last().unwrap().max, 180);
    drop(busy);

    // stride = 64 (4x4 chunks): tower rooted on flat ground still survives at stride = 64!
    let s64 = sampler.grid(0, 0, 64, 1);
    assert_eq!(s64[0].spans.last().unwrap().max, 180);
    assert_eq!(s64[0].spans.last().unwrap().state, stone);

    // `lod_decoded` still holds the sentinel (coarse reads did not thrash it).
    assert!(
        save.lod_decoded
            .lock()
            .unwrap()
            .chunks
            .contains_key(&sentinel)
    );

    // Server cap (`set_max_saved_stride(16)`) and Reduced detail (`set_approximate(true)`)
    // both leave stride 32/64 to the generator; `fork()` preserves the cap.
    sampler.set_max_saved_stride(16);
    assert_eq!(sampler.grid(0, 0, 64, 1)[0].spans[0].state, marker);
    assert_eq!(sampler.reduced_column(0, 0, 32).spans[0].state, marker);
    let mut forked = sampler.fork().expect("forkable sampler");
    assert_eq!(forked.grid(0, 0, 64, 1)[0].spans[0].state, marker);
    assert_eq!(forked.reduced_column(0, 0, 32).spans[0].state, marker);
    sampler.set_max_saved_stride(SAVED_LOD_STRIDE);
    sampler.set_approximate(true);
    assert_eq!(sampler.grid(0, 0, 32, 1)[0].spans[0].state, marker);
    assert_eq!(sampler.reduced_column(0, 0, 64).spans[0].state, marker);
    sampler.set_approximate(false);

    // Chunk-aligned origin not aligned to width (e.g., aliased offset +16)
    // samples chunks 1..3 exactly instead of shifting down to 0..2.
    assert_eq!(sampler.grid(16, 0, 32, 1)[0].spans.last().unwrap().max, 61);
    // Sub-chunk unaligned origin falls back to the generator marker.
    assert_eq!(sampler.grid(8, 0, 32, 1)[0].spans[0].state, marker);

    // Updating a chunk inside the coarse cell invalidates cached reads and reflects the new height.
    save.write_records(
        "region",
        vec![((0, 0), Some(make_chunk(0, 0, Some(220))))],
        false,
    )
    .unwrap();
    assert_eq!(sampler.grid(0, 0, 32, 1)[0].spans.last().unwrap().max, 220);
    assert_eq!(sampler.grid(0, 0, 64, 1)[0].spans.last().unwrap().max, 220);

    // Negative aligned coordinates: save (-2..0, -2..0) with a tower in (-1, -1).
    let mut neg = Vec::new();
    for cz in -2..0 {
        for cx in -2..0 {
            let top = (cx == -1 && cz == -1).then_some(150);
            neg.push(((cx, cz), Some(make_chunk(cx, cz, top))));
        }
    }
    save.write_records("region", neg, true).unwrap();
    assert_eq!(
        sampler.grid(-32, -32, 32, 1)[0].spans.last().unwrap().max,
        150
    );

    // Partial cell (one chunk missing out of 2x2): falls back to the generator marker.
    save.clear_chunks(&[(1, 1)]).unwrap();
    assert_eq!(sampler.grid(0, 0, 32, 1)[0].spans[0].state, marker);
    assert_eq!(sampler.grid(0, 0, 64, 1)[0].spans[0].state, marker);

    save.flush().unwrap();
    drop(sampler);
    drop(save);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn coarse_saved_strides_work_on_native_backend_saves() {
    struct MemBackend(std::collections::HashMap<(i32, i32), Arc<NamedTag>>);
    impl Backend for MemBackend {
        fn load_chunk(
            &self,
            x: i32,
            z: i32,
            _: &BackendContext<'_>,
        ) -> Result<Option<BackendChunk>> {
            Ok(self
                .0
                .get(&(x, z))
                .cloned()
                .map(|t| BackendChunk::Tag((*t).clone())))
        }
        fn read_tag(&self, _: &str, x: i32, z: i32) -> Result<Option<NamedTag>> {
            Ok(self.0.get(&(x, z)).cloned().map(|t| (*t).clone()))
        }
        fn write_batch(
            &self,
            _: &str,
            _: &[((i32, i32), BackendRecord<'_>)],
            _: &mut dyn FnMut((i32, i32), &std::io::Error),
        ) -> Result<()> {
            Ok(())
        }
        fn region_chunks(&self, _: i32, _: i32) -> Result<Vec<(i32, i32)>> {
            Ok(self.0.keys().copied().collect())
        }
    }

    let (registry, properties, biomes) = lod_test_registry_and_props();
    let stone = registry.default_state("minecraft:stone").unwrap();
    let marker = BlockStateId(7);
    let assets = Arc::new(crate::assets::Assets {
        registry,
        properties,
        material_states: [BlockStateId(0); 6],
        blocks_fluid_flow: Default::default(),
    });
    let mut chunks = std::collections::HashMap::new();
    for cz in 0..2 {
        for cx in 0..2 {
            let mut chunk = Chunk::empty(cx, cz);
            for z in 0..16 {
                for x in 0..16 {
                    for y in -64..=60 {
                        chunk.set(x, y, z, stone.0);
                    }
                }
            }
            if cx == 1 && cz == 0 {
                for y in 61..170 {
                    chunk.set(3, y, 5, stone.0);
                }
            }
            chunk.lit = true;
            chunks.insert(
                (cx, cz),
                Arc::new(encode_with(
                    &chunk,
                    &assets.registry,
                    &biomes,
                    None,
                    LevelShape::OVERWORLD,
                )),
            );
        }
    }
    let dir =
        std::env::temp_dir().join(format!("horizon-far-coarse-backend-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let save = Arc::new(SaveDir::with_backend(
        dir.clone(),
        LevelShape::OVERWORLD,
        Arc::new(MemBackend(chunks)),
    ));
    let mut sampler = SavedLodSampler {
        stop: Arc::default(),
        seen: save.far_changes().end(),
        generator: Arc::new(Persistent {
            inner: Arc::new(StubGen),
            save: save.clone(),
            registry: assets,
            biomes: Arc::new(biomes),
        }),
        inner: Box::new(Marker(marker)),
        cache: Default::default(),
        details: Vec::new(),
        approximate: false,
        max_saved_stride: SAVED_LOD_STRIDE,
        generated: Arc::new(crate::lod::cache::DiskCache::new(dir.join("far"), 1)),
        bake: None,
    };
    let col = sampler.grid(0, 0, 32, 1);
    assert_eq!(col[0].spans.last().unwrap().max, 170);
    // Unsaved adjacent cell falls back to the marker.
    assert_eq!(sampler.grid(32, 0, 32, 1)[0].spans[0].state, marker);
    drop(sampler);
    drop(save);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reduced_square_handles_side_0_1_and_asymmetric_row_major_layout() {
    let mut flat = crate::lod::Column::default();
    flat.spans.push(crate::lod::Span {
        min: -64,
        max: 60,
        state: BlockStateId(1),
        biome: 0,
        light: 240,
    });
    let mut tall = flat.clone();
    tall.spans.push(crate::lod::Span {
        min: 60,
        max: 160,
        state: BlockStateId(2),
        biome: 1,
        light: 240,
    });
    assert!(crate::lod::Column::reduced_square(&[], 0).spans.is_empty());
    assert_eq!(
        crate::lod::Column::reduced_square(std::slice::from_ref(&tall), 1),
        tall
    );
    // Tower only in (dx = 1, dz = 0): index 1 of row-major 2x2.
    let grid = [flat.clone(), tall, flat.clone(), flat];
    let reduced = crate::lod::Column::reduced_square(&grid, 2);
    assert_eq!(reduced.spans.last().unwrap().max, 160);
    assert_eq!(reduced.spans.last().unwrap().state, BlockStateId(2));
}
