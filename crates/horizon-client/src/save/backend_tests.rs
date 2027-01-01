use super::*;
use std::sync::atomic::AtomicUsize;

pub(super) fn registry() -> &'static BlockRegistry {
    static REGISTRY: OnceLock<BlockRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let facts: &[u8] = br#"{
                "defaults": {"minecraft:air": 0, "minecraft:bell": 1},
                "states": [
                    ["minecraft:air", true, false, "air", "minecraft:air"],
                    ["minecraft:bell", false, false, "bell", "minecraft:bell"]
                ]
            }"#;
        BlockRegistry::from_facts_json(facts).unwrap()
    })
}

pub(super) fn biomes() -> &'static Arc<Biomes> {
    static BIOMES: OnceLock<Arc<Biomes>> = OnceLock::new();
    BIOMES.get_or_init(|| {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("data/minecraft/worldgen/biome");
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("plains.json"),
            br#"{"effects":{"water_color":0}}"#,
        )
        .unwrap();
        let resources =
            horizon_assets::resource_source::ResourceRoot::directory(root.path().to_path_buf());
        Arc::new(Biomes::load_for_server(&resources).unwrap())
    })
}

pub(super) fn tables() -> SaveTables {
    SaveTables {
        block_names: vec!["minecraft:air".into(), "minecraft:bell".into()],
        block_ids: HashMap::from([("minecraft:air".into(), 0), ("minecraft:bell".into(), 1)]),
        default_state: vec![true, true],
        block_entity: vec![false, true],
        heightmaps: crate::assets::Properties::for_tests(&[
            (true, false, false, false),
            (false, false, true, true),
        ]),
        air: 0,
        poi: vec![None, Some(("minecraft:meeting", 32))],
        component_registry: None,
        component_items: HashSet::new(),
        component_item_tags: Default::default(),
        saved_items: Default::default(),
    }
}

fn assert_same_chunk(left: &Chunk, right: &Chunk, shape: LevelShape) {
    assert_eq!((left.x, left.z), (right.x, right.z));
    for y in shape.min_y..shape.min_y + shape.height {
        for z in 0..16 {
            for x in 0..16 {
                assert_eq!(left.get(x, y, z), right.get(x, y, z), "block {x} {y} {z}");
            }
        }
    }
    assert_eq!(left.structure_refs, right.structure_refs);
    match (left.saved.as_deref(), right.saved.as_deref()) {
        (Some(left), Some(right)) => {
            assert_eq!(left.last_update, right.last_update);
            assert_eq!(left.root, right.root);
            assert_eq!(left.block_entities, right.block_entities);
            assert_eq!(left.block_ticks, right.block_ticks);
            assert_eq!(left.fluid_ticks, right.fluid_ticks);
        }
        (None, None) => {}
        _ => panic!("saved chunk data differs"),
    }
}

#[test]
fn rest_codec_reconstructs_the_non_section_chunk_data() {
    let registry = registry();
    let biomes = biomes();
    let tables = tables();
    let shape = LevelShape::OVERWORLD;
    let mut chunk = Chunk::empty(3, -2);
    chunk.set(1, 70, 2, 1);
    chunk
        .structure_refs
        .push(("minecraft:village".into(), (12, -8)));
    let mut extras = ChunkExtras {
        last_update: 91,
        ..ChunkExtras::default()
    };
    extras.root.insert("example:kept".into(), Tag::Long(42));
    extras.block_entities.push(Tag::compound([
        ("id", string("example:unknown_block_entity")),
        ("x", Tag::Int(49)),
        ("y", Tag::Int(70)),
        ("z", Tag::Int(-30)),
        ("custom", string("kept")),
    ]));
    extras.block_ticks.push(SavedTick {
        kind: TickTypeId(1),
        pos: BlockPos::new(49, 70, -30),
        delay: 17,
        priority: TickPriority::High,
    });
    extras.fluid_ticks.push(SavedTick {
        kind: TickTypeId(fluid_id("minecraft:water").unwrap()),
        pos: BlockPos::new(49, 70, -30),
        delay: 21,
        priority: TickPriority::High,
    });
    chunk.saved = Some(Arc::new(extras));

    let encoded = encode_with(&chunk, registry, biomes, Some(&tables), shape);
    let rest = encode_rest(&chunk, registry, biomes, Some(&tables), shape);
    assert_eq!(rest.tag.get("sections"), Some(&Tag::List(Vec::new())));
    assert!(rest.tag.get("Heightmaps").is_none());
    assert!(rest.tag.get("block_ticks").is_none());
    assert!(rest.tag.get("fluid_ticks").is_none());
    assert_eq!(
        encode_rest_saved(&chunk, registry, biomes, Some(&tables), shape, None).tag,
        rest.tag
    );

    let sections = NamedTag {
        name: encoded.name.clone(),
        tag: Tag::compound([
            (
                "DataVersion",
                encoded.tag.get("DataVersion").unwrap().clone(),
            ),
            ("xPos", Tag::Int(chunk.x)),
            ("zPos", Tag::Int(chunk.z)),
            ("Status", string("minecraft:full")),
            ("sections", encoded.tag.get("sections").unwrap().clone()),
        ]),
    };
    let mut restored = decode_with(&sections, registry, biomes, Some(&tables), shape.column())
        .expect("sections decode");
    let mut rest = rest;
    // A backend stores tick lists separately and puts them back before decode_rest.
    for key in ["block_ticks", "fluid_ticks"] {
        if let Some(ticks) = encoded.tag.get(key) {
            put(&mut rest.tag, key, ticks.clone());
        }
    }
    decode_rest(&rest, &mut restored, registry, Some(&tables));
    let expected = decode_with(&encoded, registry, biomes, Some(&tables), shape.column())
        .expect("full record decodes");
    let saved = expected.saved.as_ref().unwrap();
    assert_eq!(saved.block_entities.len(), 1);
    assert_eq!(saved.block_ticks.len(), 1);
    assert_eq!(saved.fluid_ticks.len(), 1);
    assert_same_chunk(&expected, &restored, shape);
}

type ChunkTags = HashMap<(i32, i32), NamedTag>;
type WriteGate = (mpsc::Sender<()>, mpsc::Receiver<()>);

#[derive(Default)]
struct MemoryBackend {
    records: Mutex<HashMap<String, ChunkTags>>,
    chunks: Mutex<HashMap<(i32, i32), Chunk>>,
    chunk_tags: Mutex<ChunkTags>,
    write_gate: Mutex<Option<WriteGate>>,
    region_chunk_queries: AtomicUsize,
    fail_chunk_read: Option<(i32, i32)>,
    fail_tag_read: Option<(i32, i32)>,
}

impl MemoryBackend {
    fn seed_tag(&self, folder: &str, key: (i32, i32), tag: NamedTag) {
        self.records
            .lock()
            .unwrap()
            .entry(folder.to_owned())
            .or_default()
            .insert(key, tag);
    }
}

impl Backend for MemoryBackend {
    fn load_chunk(
        &self,
        x: i32,
        z: i32,
        _context: &BackendContext<'_>,
    ) -> Result<Option<BackendChunk>> {
        if self.fail_chunk_read == Some((x, z)) {
            return Err("native chunk read failed".into());
        }
        let chunk = self.chunks.lock().unwrap().get(&(x, z)).cloned();
        if let Some(chunk) = chunk {
            return Ok(Some(BackendChunk::Chunk(Box::new(chunk))));
        }
        if let Some(tag) = self.chunk_tags.lock().unwrap().get(&(x, z)).cloned() {
            return Ok(Some(BackendChunk::Tag(tag)));
        }
        Ok(self.read_tag("region", x, z)?.map(BackendChunk::Tag))
    }

    fn read_tag(&self, folder: &str, x: i32, z: i32) -> Result<Option<NamedTag>> {
        if folder == "region" && self.fail_tag_read == Some((x, z)) {
            return Err("native proto read failed".into());
        }
        Ok(self
            .records
            .lock()
            .map_err(|_| "memory records poisoned")?
            .get(folder)
            .and_then(|records| records.get(&(x, z)))
            .cloned())
    }

    fn write_batch(
        &self,
        folder: &str,
        records: &[((i32, i32), BackendRecord<'_>)],
        _: &mut dyn FnMut((i32, i32), &std::io::Error),
    ) -> Result<()> {
        let gate = self.write_gate.lock().unwrap().take();
        if let Some((started, release)) = gate {
            started.send(())?;
            release.recv_timeout(std::time::Duration::from_secs(5))?;
        }
        let mut tags = self.records.lock().map_err(|_| "memory records poisoned")?;
        let mut chunks = self.chunks.lock().map_err(|_| "memory chunks poisoned")?;
        let folder_tags = tags.entry(folder.to_owned()).or_default();
        for (key, record) in records {
            match record {
                BackendRecord::Chunk(chunk, context, blending) => {
                    folder_tags.insert(
                        *key,
                        encode_rest_saved(
                            chunk,
                            context.registry,
                            context.biomes,
                            context.tables,
                            context.shape,
                            *blending,
                        ),
                    );
                    chunks.insert(*key, (**chunk).clone());
                }
                BackendRecord::Tag(tag) => {
                    folder_tags.insert(*key, (*tag).clone());
                    if folder == "region" {
                        chunks.remove(key);
                    }
                }
                BackendRecord::Delete => {
                    folder_tags.remove(key);
                    if folder == "region" {
                        chunks.remove(key);
                    }
                }
            }
        }
        Ok(())
    }

    fn region_chunks(&self, rx: i32, rz: i32) -> Result<Vec<(i32, i32)>> {
        self.region_chunk_queries.fetch_add(1, Ordering::Relaxed);
        Ok(self
            .records
            .lock()
            .map_err(|_| "memory records poisoned")?
            .get("region")
            .into_iter()
            .flat_map(|records| records.keys().copied())
            .filter(|(x, z)| x >> 5 == rx && z >> 5 == rz)
            .collect())
    }
}

#[test]
fn asynchronous_terrain_rejections_keep_old_poi_until_the_repair_is_durable() {
    let dir = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
    let save = open();
    assert!(save.tables.set(Arc::new(tables())).is_ok());
    let mut previous = Chunk::empty(1, 0);
    previous.set(2, 70, 2, 1);
    save.save(&[Arc::new(previous)], registry(), biomes())
        .unwrap();
    let old_poi = save.read_record("poi", 1, 0).unwrap();
    let mut chunks = [0, 1, 2].map(|x| {
        let mut chunk = Chunk::empty(x, 0);
        chunk.set(1, 70, 2, 1);
        Arc::new(chunk)
    });
    let repaired = chunks[1].clone();
    let mut extra = ChunkExtras::default();
    extra.root.insert("example:bad".into(), Tag::End);
    Arc::make_mut(&mut chunks[1]).saved = Some(Arc::new(extra));
    save.save_later(&chunks, registry(), biomes()).unwrap();
    save.flush_columns(&[(1, 0)]).unwrap();
    assert_eq!(save.failed_chunk_writes(), HashSet::from([(1, 0)]));
    save.flush().unwrap();
    assert!(save.writes_finished().unwrap());
    let error = save.ensure_durable().unwrap_err().to_string();
    assert_eq!(error.matches("region record 1,0").count(), 1, "{error}");
    assert_eq!(save.failed_chunk_writes(), HashSet::from([(1, 0)]));
    assert_eq!(save.pending_writes(), 2);
    let pending_poi = save.read_record("poi", 1, 0).unwrap();
    assert_ne!(pending_poi, old_poi);
    let on_disk = open();
    assert_eq!(on_disk.read_record("poi", 1, 0).unwrap(), old_poi);
    for x in [0, 1, 2] {
        let stored = on_disk.load(x, 0, registry(), biomes()).unwrap();
        assert_eq!(stored.get(1, 70, 2), u32::from(x != 1));
        assert_eq!(stored.get(2, 70, 2), u32::from(x == 1));
        assert!(on_disk.read_record("poi", x, 0).is_some());
    }
    drop(on_disk);

    save.save_later(&[repaired], registry(), biomes()).unwrap();
    save.flush_columns(&[(1, 0)]).unwrap();
    assert!(save.failed_chunk_writes().is_empty());
    save.flush_durable().unwrap();
    assert!(save.failed_chunk_writes().is_empty());
    assert_eq!(save.pending_writes(), 0);
    drop(save);
    let reopened = open();
    let stored = reopened.load(1, 0, registry(), biomes()).unwrap();
    assert_eq!(stored.get(1, 70, 2), 1);
    assert_eq!(reopened.read_record("poi", 1, 0).unwrap(), pending_poi);
}

#[test]
fn skipped_terrain_never_publishes_claims_and_a_repair_cannot_change_its_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
    let save = open();
    assert!(save.tables.set(Arc::new(tables())).is_ok());
    let mut previous = Chunk::empty(1, 0);
    previous.set(2, 70, 2, 1);
    save.save(&[Arc::new(previous)], registry(), biomes())
        .unwrap();
    let old_poi = save.read_record("poi", 1, 0).unwrap();
    let mut chunk = Chunk::empty(1, 0);
    chunk.set(1, 70, 2, 1);
    let chunks = [Arc::new(chunk)];
    let record = |value| {
        Record::Tag(Arc::new(NamedTag {
            name: "".into(),
            tag: Tag::compound([("value", value)]),
        }))
    };
    let older = save
        .register(
            Folder::Region,
            vec![((1, 0), record(Tag::Int(1)))],
            save.poi_snapshots(&chunks),
        )
        .unwrap();
    // The second producer has registered, but not submitted. The older
    // terrain is stale, and its POI must not outrun the newer terrain.
    let mut newer = save
        .register(Folder::Region, vec![((1, 0), record(Tag::End))], Vec::new())
        .unwrap();
    let (reply, result) = mpsc::channel();
    newer.reply = Some(reply);
    save.submit(older).unwrap();
    save.submit(newer).unwrap();
    save.flush().unwrap();
    assert_eq!(open().read_record("poi", 1, 0).unwrap(), old_poi);
    assert!(save.ensure_durable().is_err());

    // Let another producer repair the coordinate before the waiter runs.
    save.save(&chunks, registry(), biomes()).unwrap();
    save.flush_durable().unwrap();
    let errors = result.recv().unwrap();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("region record 1,0"), "{errors:?}");
    assert!(errors[0].contains("named value"), "{errors:?}");
    drop(save);
    let reopened = open();
    assert_ne!(reopened.read_record("poi", 1, 0).unwrap(), old_poi);
    assert_eq!(
        reopened
            .load(1, 0, registry(), biomes())
            .unwrap()
            .get(1, 70, 2),
        1
    );
}

#[test]
fn an_unreadable_poi_record_is_not_overwritten_with_fresh_claims() {
    let dir = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
    let save = open();
    assert!(save.tables.set(Arc::new(tables())).is_ok());
    let path = save.region_path("poi", 0, 0);
    let region = cached_region(&save.poi_regions, (0, 0), &path, true)
        .unwrap()
        .unwrap();
    let old = ChunkRecord {
        compression: Compression::Gzip,
        compressed: vec![0xff; 16],
        timestamp: 7,
    };
    {
        let mut region = region.lock().unwrap();
        region.write(ChunkPos::new(1, 0), &old).unwrap();
        region.sync().unwrap();
    }
    drop(region);
    let chunks = [0, 1, 2].map(|x| {
        let mut chunk = Chunk::empty(x, 0);
        chunk.set(1, 70, 2, 1);
        Arc::new(chunk)
    });
    let error = save.save(&chunks, registry(), biomes()).unwrap_err();
    assert!(error.to_string().contains("poi record 1,0"), "{error}");
    assert!(save.flush().is_ok());
    assert!(save.ensure_durable().is_err());
    assert_eq!(save.failed_chunk_writes(), HashSet::from([(1, 0)]));
    drop(save);

    let reopened = open();
    for x in [0, 2] {
        assert!(reopened.read_record("poi", x, 0).is_some());
    }
    let mut region = RegionFile::open(&path).unwrap();
    let kept = region.read(ChunkPos::new(1, 0)).unwrap().unwrap();
    assert_eq!(kept.compressed, old.compressed);
}

/// Makes empty chunks, each with one entity of its own; a block marks one restored from a decorated proto
/// chunk.
struct Generator;
impl ChunkGenerator for Generator {
    type Worker = ();
    fn worker(&self) {}
    fn proto(&self, _: &mut (), x: i32, z: i32) -> crate::streaming::Proto {
        Box::new((x, z, false))
    }
    fn restore_proto(&self, proto: &mut crate::streaming::Proto, saved: SavedProto) {
        proto.downcast_mut::<(i32, i32, bool)>().unwrap().2 = saved.decorated;
    }
    fn finish(&self, proto: crate::streaming::Proto) -> Chunk {
        let (x, z, restored) = *proto.downcast::<(i32, i32, bool)>().unwrap();
        let mut chunk = Chunk::empty(x, z);
        chunk.fresh = true;
        chunk.entities.push(entity("placed"));
        if restored {
            chunk.set(0, 64, 0, 1);
        }
        chunk
    }
}
fn entity(id: &str) -> Tag {
    Tag::compound([("id", string(id))])
}

/// A streamer that generates the chunks `save` doesn't hold.
pub(super) fn streaming(save: Arc<SaveDir>) -> crate::streaming::Streaming {
    use crate::{blocks::BlockFacts, light::LightTables, mesher::MeshTables};
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("gameplay-facts.json"),
        r#"{"states":[{"id":0},{"id":1}]}"#,
    )
    .unwrap();
    let assets = Arc::new(crate::assets::Assets {
        registry: registry().clone(),
        properties: tables().heightmaps,
        material_states: [BlockStateId(0); 6],
        blocks_fluid_flow: Default::default(),
    });
    let facts = BlockFacts::load_with_behaviour_json(
        root.path(),
        registry(),
        &serde_json::json!({
            "states": [[0, 0], [0, 0]],
            "blocks": [
                {"name": "minecraft:air", "class": ["Block"]},
                {"name": "minecraft:bell", "class": ["Block"]},
            ],
        }),
    )
    .unwrap();
    let resources = horizon_assets::resource_source::ResourceRoot::directory(root.path().into());
    let render = Arc::new(assets.reload_for_server(&resources).unwrap());
    let context = Arc::new(crate::streaming::WorkerContext {
        tables: Arc::new(
            MeshTables::new(
                &assets,
                &render,
                &facts,
                horizon_world::block_render::FaceVisibility::empty(),
                None,
            )
            .unwrap(),
        ),
        light: Arc::new(LightTables::new(&facts)),
        biomes: biomes().clone(),
        assets: assets.clone(),
        render,
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
    });
    let generator = Arc::new(Persistent {
        inner: Arc::new(Generator),
        save,
        registry: assets,
        biomes: biomes().clone(),
    });
    let mut streaming = crate::streaming::Streaming::new(generator, context, 1);
    streaming.radius = 4;
    streaming
}

#[test]
fn loaded_columns_share_uniform_sections_without_relighting() {
    let dir = tempfile::tempdir().unwrap();
    let save = Arc::new(SaveDir::new(
        dir.path().to_path_buf(),
        LevelShape::OVERWORLD,
    ));
    assert!(save.tables.set(Arc::new(tables())).is_ok());
    let chunks = [0, 1].map(|x| {
        let mut chunk = Chunk::empty(x, 0);
        chunk.lit = true;
        Arc::make_mut(&mut chunk.sections[0]).light = Light::Uniform(0x20);
        Arc::new(chunk)
    });
    save.save(&chunks, registry(), biomes()).unwrap();

    let mut world = crate::world::World::new(BlockStateId(0), 0);
    let mut streaming = streaming(save);
    for x in [0, 1] {
        assert!(streaming.set_forced_loaded(&mut world, x, 0, true));
        let chunk = &world.chunks[&(x, 0)];
        assert!(chunk.light_loaded);
        assert_eq!(chunk.sections[0].light(0), 0x20);
        assert_eq!(chunk.sections[1].light(0), 0xF0);
        let mut census = crate::chunk::ColumnCensus::default();
        chunk.census(&mut census, &mut Default::default());
        assert_eq!(census.unique_sections, 2);
    }

    // A tentative write and its rollback must leave the other air sections
    // and a snapshot taken between the two writes alone.
    assert!(world.set_stored(0, 64, 0, BlockStateId(1)));
    assert_eq!(world.block(0, 80, 0), BlockStateId(0));
    assert_eq!(world.block(16, 64, 0), BlockStateId(0));
    let snapshot = Arc::clone(&world.chunks[&(0, 0)]);
    assert!(world.set_stored(0, 64, 0, BlockStateId(0)));
    assert_eq!(world.block(0, 64, 0), BlockStateId(0));
    assert_eq!(snapshot.get(0, 64, 0), 1);
}

/// `SerializableChunkData.read`: a record that names another chunk is that slot's chunk, so the
/// area around it still loads.
#[test]
fn a_record_naming_another_chunk_loads_in_its_slot() {
    let dir = tempfile::tempdir().unwrap();
    let mut other = Chunk::empty(5, 3);
    other.set(1, 64, 2, 1);
    let bytes = nbt::write_named(&encode(&other, registry(), biomes()), Limits::chunks()).unwrap();
    let record = ChunkRecord::from_bytes(&bytes, Compression::Zlib, 1).unwrap();
    fs::create_dir_all(dir.path().join("region")).unwrap();
    let mut region =
        RegionFile::open_writable(region_path(dir.path(), "region", 0, 0), true).unwrap();
    region.write(ChunkPos::new(0, 0), &record).unwrap();
    region.sync().unwrap();
    drop(region);

    let save = Arc::new(SaveDir::new(
        dir.path().to_path_buf(),
        LevelShape::OVERWORLD,
    ));
    assert!(save.tables.set(Arc::new(tables())).is_ok());
    let mut world = crate::world::World::new(BlockStateId(0), 0);
    let mut streaming = streaming(save);
    streaming.mesh = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !(-1..=1).all(|z| (-1..=1).all(|x| streaming.is_lit(x, z))) {
        assert!(
            std::time::Instant::now() < deadline,
            "the area never loaded"
        );
        let _ = streaming.update(&mut world);
        streaming.wait(std::time::Duration::from_millis(5));
    }
    assert_eq!(world.block(1, 64, 2), BlockStateId(1));
}

/// `SerializableChunkData.parse` filters the ticks by the position in the record, before `read`
/// moves the chunk: a tick inside the slot is dropped, and one in the named chunk isn't in the slot.
#[test]
fn a_record_naming_another_chunk_schedules_no_ticks_in_its_slot() {
    let tick = |id: &str, x: i32, z: i32| {
        let mut tick = Tag::Compound(Default::default());
        put(&mut tick, "i", Tag::String(id.into()));
        for (key, value) in [("x", x), ("y", 64), ("z", z), ("t", 7), ("p", 0)] {
            put(&mut tick, key, Tag::Int(value));
        }
        tick
    };
    // One tick in chunk (0, 0), the slot, and one in chunk (5, 3).
    let ticks = |id: &str| Tag::List(vec![tick(id, 3, 4), tick(id, 81, 50)]);
    let loaded = |x: i32, z: i32| {
        let dir = tempfile::tempdir().unwrap();
        let mut root = encode(&Chunk::empty(x, z), registry(), biomes());
        put(&mut root.tag, "block_ticks", ticks("minecraft:bell"));
        put(&mut root.tag, "fluid_ticks", ticks("minecraft:water"));
        let bytes = nbt::write_named(&root, Limits::chunks()).unwrap();
        let record = ChunkRecord::from_bytes(&bytes, Compression::Zlib, 1).unwrap();
        fs::create_dir_all(dir.path().join("region")).unwrap();
        let mut region =
            RegionFile::open_writable(region_path(dir.path(), "region", 0, 0), true).unwrap();
        region.write(ChunkPos::new(0, 0), &record).unwrap();
        region.sync().unwrap();
        drop(region);
        let save = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
        assert!(save.tables.set(Arc::new(tables())).is_ok());
        let chunk = save.load(0, 0, registry(), biomes()).unwrap();
        assert_eq!((chunk.x, chunk.z), (0, 0));
        let extras = chunk.saved.unwrap();
        (extras.block_ticks.len(), extras.fluid_ticks.len())
    };
    assert_eq!(loaded(0, 0), (1, 1), "the slot's own record keeps its tick");
    assert_eq!(loaded(5, 3), (0, 0));
}

/// The chunks a pregeneration is past reach the generator of a saved world.
#[test]
fn a_saved_world_forgets_what_its_generator_keeps() {
    struct Starts(Mutex<HashSet<(i32, i32)>>);
    impl ChunkGenerator for Starts {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), x: i32, z: i32) -> crate::streaming::Proto {
            Box::new((x, z))
        }
        fn finish(&self, _: crate::streaming::Proto) -> Chunk {
            Chunk::empty(0, 0)
        }
        fn forget_starts_of(&self, which: &dyn Fn(i32, i32) -> bool) {
            self.0.lock().unwrap().retain(|&(x, z)| !which(x, z));
        }
        fn forget_samples_of(&self, which: &dyn Fn(i32, i32) -> bool) {
            self.forget_starts_of(which);
        }
    }
    let root = tempfile::tempdir().unwrap();
    let generator = Persistent {
        inner: Arc::new(Starts(Mutex::new(HashSet::from([(1, 2), (3, 4)])))),
        save: Arc::new(SaveDir::new(
            root.path().join("world"),
            LevelShape::OVERWORLD,
        )),
        registry: Arc::new(crate::assets::Assets {
            registry: registry().clone(),
            properties: tables().heightmaps,
            material_states: [BlockStateId(0); 6],
            blocks_fluid_flow: Default::default(),
        }),
        biomes: biomes().clone(),
    };
    generator.forget_starts_of(&|x, _| x == 1);
    assert_eq!(*generator.inner.0.lock().unwrap(), HashSet::from([(3, 4)]));
    generator.forget_samples_of(&|x, _| x == 3);
    assert!(generator.inner.0.lock().unwrap().is_empty());
}

#[test]
fn synchronous_forceload_generates_after_a_native_read_error() {
    use crate::world::World;

    let root = tempfile::tempdir().unwrap();
    let full_key = (0, 0);
    let full_control = (2, 0);
    let proto_key = (1, 0);
    let corrupt_key = (0, 1);
    let valid_key = (1, 1);
    let terrain = |(x, z)| NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            ("Status", string("minecraft:features")),
            ("xPos", Tag::Int(x)),
            ("zPos", Tag::Int(z)),
            (
                "structures",
                Tag::compound([("starts", Tag::Compound(Compound::new()))]),
            ),
        ]),
    };
    let full_chunk = |(x, z)| {
        let mut chunk = Chunk::empty(x, z);
        chunk.generated = true;
        chunk.set(0, 64, 0, 1);
        chunk
    };
    let proto_cases = [
        (proto_key, terrain(proto_key)),
        (corrupt_key, terrain((2, 0))),
        (valid_key, terrain(valid_key)),
    ];
    let backend = Arc::new(MemoryBackend {
        fail_chunk_read: Some(full_key),
        fail_tag_read: Some(proto_key),
        ..Default::default()
    });
    for key in [full_key, full_control] {
        backend.chunks.lock().unwrap().insert(key, full_chunk(key));
    }
    for (key, tag) in &proto_cases {
        backend.seed_tag("region", *key, tag.clone());
        backend.chunk_tags.lock().unwrap().insert(*key, tag.clone());
    }
    let save = Arc::new(SaveDir::with_backend(
        root.path().join("world"),
        LevelShape::OVERWORLD,
        backend.clone(),
    ));
    save.tables.set(Arc::new(tables())).ok().unwrap();
    let mut streaming = streaming(save);
    let mut world = World::new(BlockStateId(0), 0);
    for (x, z) in [full_key, full_control, proto_key, corrupt_key, valid_key] {
        assert!(streaming.set_forced_loaded(&mut world, x, z, true));
        assert!(world.chunks[&(x, z)].generated);
    }
    assert_eq!(world.chunks[&full_control].get(0, 64, 0), 1);
    assert_eq!(world.chunks[&valid_key].get(0, 64, 0), 1);
    assert_eq!(world.chunks[&full_key].get(0, 64, 0), 0);
    assert_eq!(world.chunks[&proto_key].get(0, 64, 0), 0);
    assert_eq!(world.chunks[&corrupt_key].get(0, 64, 0), 0);
}

/// An entity can be saved in a chunk that has never been generated: one that was teleported there.
/// `PersistentEntitySectionManager` reads a chunk's stored entities when it becomes accessible,
/// whatever its terrain came from, and before it stores any there.
#[test]
fn a_generated_chunk_takes_the_entities_saved_in_it_once() {
    use crate::world::World;

    let dir = tempfile::tempdir().unwrap();
    let open = || {
        let save = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
        assert!(save.tables.set(Arc::new(tables())).is_ok());
        Arc::new(save)
    };
    let (new, proto, bare) = ((0, 0), (1, 0), (2, 0));
    let save = open();
    save.save_entities(vec![
        (new, vec![entity("in new")]),
        (proto, vec![entity("in proto")]),
    ])
    .unwrap();
    let mut column = Chunk::empty(proto.0, proto.1);
    column.set(0, 64, 0, 1);
    save.save_protos(
        vec![SavedProto {
            column,
            decorated: true,
            block_entities: Vec::new(),
            entities: Vec::new(),
            noise_biomes: None,
            retrogen: None,
            terrain_pending: false,
            item_registry: None,
        }],
        registry(),
        biomes(),
    )
    .unwrap();
    save.flush().unwrap();
    drop(save);

    let expected = [
        (new, vec![entity("placed"), entity("in new")]),
        (proto, vec![entity("placed"), entity("in proto")]),
        (bare, vec![entity("placed")]),
    ];
    // Generated, then read back.
    for generated in [true, false] {
        let save = open();
        let mut streaming = streaming(save.clone());
        let mut world = World::new(BlockStateId(0), 0);
        for ((x, z), _) in &expected {
            assert!(streaming.set_forced_loaded(&mut world, *x, *z, true));
            assert_eq!(world.chunks[&(*x, *z)].generated, generated);
        }
        for ((x, z), entities) in &expected {
            let got: Vec<_> = world
                .loaded_entities
                .iter()
                .filter(|(key, _)| key == &(*x, *z))
                .flat_map(|(_, entities)| entities.clone())
                .map(|e| e.into_parts().0)
                .collect();
            assert_eq!(&got, entities, "({x}, {z}) generated: {generated}");
            save.save_later(&[world.chunks[&(*x, *z)].clone()], registry(), biomes())
                .unwrap();
            save.save_entities_later(vec![((*x, *z), got)]).unwrap();
        }
        assert_eq!(world.chunks[&proto].get(0, 64, 0), 1);
        save.flush().unwrap();
    }
}

/// A generated chunk's save leaves an entity record alone that could not be read, as a loaded one's does.
#[test]
fn a_generated_chunk_keeps_an_entity_record_it_could_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let save = Arc::new(SaveDir::new(
        dir.path().to_path_buf(),
        LevelShape::OVERWORLD,
    ));
    assert!(save.tables.set(Arc::new(tables())).is_ok());
    let path = save.region_path("entities", 0, 0);
    let region = cached_region(&save.entity_regions, (0, 0), &path, true)
        .unwrap()
        .unwrap();
    // Of a newer version, and without what this one reads.
    let newer = NamedTag {
        name: "".into(),
        tag: Tag::compound([("DataVersion", Tag::Int(WORLD_DATA_VERSION + 1))]),
    };
    let unreadable = ChunkRecord::from_nbt(&newer, Compression::Zlib, 7, Limits::saved()).unwrap();
    {
        let mut region = region.lock().unwrap();
        region.write(ChunkPos::new(0, 0), &unreadable).unwrap();
        region.sync().unwrap();
    }
    let mut world = crate::world::World::new(BlockStateId(0), 0);
    assert!(streaming(save.clone()).set_forced_loaded(&mut world, 0, 0, true));
    assert!(world.chunks[&(0, 0)].generated);
    let mut dropped = (*world.chunks[&(0, 0)]).clone();
    dropped.entities.push(entity("placed"));
    streaming(save.clone()).save_finished(dropped);
    save.flush().unwrap();
    let kept = region.lock().unwrap().read(ChunkPos::new(0, 0));
    assert_eq!(kept.unwrap().unwrap().compressed, unreadable.compressed);
}

#[test]
fn save_dir_routes_chunks_entities_and_poi_through_the_backend() {
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(MemoryBackend::default());
    let save = SaveDir::with_backend(
        root.path().to_path_buf(),
        LevelShape::OVERWORLD,
        backend.clone(),
    );
    assert!(save.tables.set(Arc::new(tables())).is_ok());
    let old_poi = NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            (
                "Sections",
                Tag::compound([(
                    "4",
                    Tag::compound([(
                        "Records",
                        Tag::List(vec![Tag::compound([
                            ("pos", Tag::IntArray(vec![1, 70, 2])),
                            ("type", string("minecraft:meeting")),
                            ("free_tickets", Tag::Int(7)),
                        ])]),
                    )]),
                )]),
            ),
        ]),
    };
    backend.seed_tag("poi", (0, 0), old_poi);

    let mut chunk = Chunk::empty(0, 0);
    chunk.set(1, 70, 2, 1);
    chunk.set(2, 70, 2, 1);
    chunk
        .structure_refs
        .push(("minecraft:village".into(), (4, 5)));
    let biomes = biomes();
    save.save_later(&[Arc::new(chunk.clone())], registry(), biomes)
        .unwrap();
    save.flush().unwrap();
    let loaded = save
        .load(0, 0, registry(), biomes)
        .expect("backend chunk loads");
    assert_same_chunk(&loaded, &chunk, LevelShape::OVERWORLD);
    assert!(backend.chunks.lock().unwrap().contains_key(&(0, 0)));

    let entities = vec![Tag::compound([("id", string("example:entity"))])];
    save.save_entities(vec![((0, 0), entities.clone())])
        .unwrap();
    assert_eq!(save.load_entities(0, 0), entities);
    save.save_entities(vec![((0, 0), Vec::new())]).unwrap();
    assert!(backend.read_tag("entities", 0, 0).unwrap().is_none());
    let poi = save.read_record("poi", 0, 0).expect("POI saved");
    let Some(Tag::List(records)) = poi
        .tag
        .get("Sections")
        .and_then(|s| s.get("4"))
        .and_then(|s| s.get("Records"))
    else {
        panic!("POI records are missing");
    };
    assert_eq!(records.len(), 2);
    let tickets = |x| {
        let record = records
            .iter()
            .find(|record| record.get("pos") == Some(&Tag::IntArray(vec![x, 70, 2])))
            .unwrap();
        number(record.get("free_tickets"))
    };
    assert_eq!(tickets(1), Some(7));
    assert_eq!(tickets(2), Some(32));
    assert!(!root.path().join("region").exists());
    assert!(!root.path().join("entities").exists());
    assert!(!root.path().join("poi").exists());
}

/// With a claim snapshot installed, a rewrite writes the live counts: a
/// meeting point three villagers now hold saves 29 free (not the file's 7),
/// and one nobody holds saves its max (not the file's claimed 0).
#[test]
fn an_installed_claim_snapshot_overrides_the_saved_poi_counts() {
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(MemoryBackend::default());
    let save = SaveDir::with_backend(
        root.path().to_path_buf(),
        LevelShape::OVERWORLD,
        backend.clone(),
    );
    assert!(save.tables.set(Arc::new(tables())).is_ok());
    let record = |pos: [i32; 3], tickets: Option<i32>| {
        let mut r = vec![
            ("pos", Tag::IntArray(pos.to_vec())),
            ("type", string("minecraft:meeting")),
        ];
        if let Some(t) = tickets {
            r.push(("free_tickets", Tag::Int(t)));
        }
        Tag::compound(r)
    };
    let old_poi = NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            (
                "Sections",
                Tag::compound([(
                    "4",
                    Tag::compound([(
                        "Records",
                        Tag::List(vec![record([1, 70, 2], Some(7)), record([2, 70, 2], None)]),
                    )]),
                )]),
            ),
        ]),
    };
    backend.seed_tag("poi", (0, 0), old_poi);
    save.install_poi_claim_snapshot(Arc::new(HashMap::from([([1, 70, 2], 3)])));

    let mut chunk = Chunk::empty(0, 0);
    chunk.set(1, 70, 2, 1);
    chunk.set(2, 70, 2, 1);
    save.save_later(&[Arc::new(chunk)], registry(), biomes())
        .unwrap();
    save.flush().unwrap();
    let poi = save.read_record("poi", 0, 0).expect("POI saved");
    let Some(Tag::List(records)) = poi
        .tag
        .get("Sections")
        .and_then(|s| s.get("4"))
        .and_then(|s| s.get("Records"))
    else {
        panic!("POI records are missing");
    };
    let tickets = |x| {
        let record = records
            .iter()
            .find(|record| record.get("pos") == Some(&Tag::IntArray(vec![x, 70, 2])))
            .unwrap();
        number(record.get("free_tickets"))
    };
    assert_eq!(tickets(1), Some(29));
    assert_eq!(tickets(2), Some(32));
}

#[test]
fn concurrent_region_poi_writes_preserve_each_regions_claim_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(MemoryBackend::default());
    let save = SaveDir::with_backend(
        root.path().to_path_buf(),
        LevelShape::OVERWORLD,
        backend.clone(),
    );
    assert!(save.tables.set(Arc::new(tables())).is_ok());

    // Gate the writer thread so both regions queue their POI writes before the writer encodes them.
    let (signal_started, started) = mpsc::channel();
    let (release, wait_for_release) = mpsc::channel();
    *backend.write_gate.lock().unwrap() = Some((signal_started, wait_for_release));

    let mut chunk_a = Chunk::empty(0, 0);
    chunk_a.set(1, 70, 2, 1);
    let mut chunk_b = Chunk::empty(1, 0);
    chunk_b.set(1, 70, 2, 1); // world x = 17

    let claims_a = Arc::new(HashMap::from([([1, 70, 2], 3)]));
    let claims_b = Arc::new(HashMap::from([([17, 70, 2], 5)]));

    save.save_later_with_poi_claims(
        &[Arc::new(chunk_a)],
        registry(),
        biomes(),
        None,
        Some(claims_a),
    )
    .unwrap();
    started
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("writer picked up first batch");

    save.save_later_with_poi_claims(
        &[Arc::new(chunk_b)],
        registry(),
        biomes(),
        None,
        Some(claims_b),
    )
    .unwrap();

    let _ = release.send(());
    save.flush().unwrap();

    let free_tickets_at = |cx: i32, wx: i32| {
        let poi = save.read_record("poi", cx, 0).expect("POI saved");
        let Some(Tag::List(records)) = poi
            .tag
            .get("Sections")
            .and_then(|s| s.get("4"))
            .and_then(|s| s.get("Records"))
        else {
            panic!("POI records are missing for chunk ({cx}, 0)");
        };
        let record = records
            .iter()
            .find(|r| r.get("pos") == Some(&Tag::IntArray(vec![wx, 70, 2])))
            .expect("POI record at expected pos");
        number(record.get("free_tickets"))
    };

    assert_eq!(
        free_tickets_at(0, 1),
        Some(29),
        "region A's POI write must preserve its own 3 taken tickets"
    );
    assert_eq!(
        free_tickets_at(1, 17),
        Some(27),
        "region B's POI write must preserve its own 5 taken tickets"
    );
}

#[test]
fn queued_backend_write_overrides_the_stored_chunk() {
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(MemoryBackend::default());
    let save = SaveDir::with_backend(
        root.path().to_path_buf(),
        LevelShape::OVERWORLD,
        backend.clone(),
    );
    backend
        .chunks
        .lock()
        .unwrap()
        .insert((0, 0), Chunk::empty(0, 0));
    let (signal_started, started) = mpsc::channel();
    let (release, wait_for_release) = mpsc::channel();
    *backend.write_gate.lock().unwrap() = Some((signal_started, wait_for_release));
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(1, 70, 2, 1);
    chunk.lit = true;
    save.save_later(&[Arc::new(chunk)], registry(), biomes())
        .unwrap();
    started
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    let queued = save.load(0, 0, registry(), biomes());
    let far = save.load_far(0, 0, registry(), biomes());
    release.send(()).unwrap();
    save.flush().unwrap();
    assert_eq!(queued.unwrap().get(1, 70, 2), 1);
    assert_eq!(far.unwrap().get(1, 70, 2), 1);
}

#[test]
fn backend_chunk_tags_decode_without_a_metadata_read() {
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(MemoryBackend::default());
    let save = SaveDir::with_backend(
        root.path().to_path_buf(),
        LevelShape::OVERWORLD,
        backend.clone(),
    );
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(1, 70, 2, 1);
    chunk.lit = true;
    backend
        .chunk_tags
        .lock()
        .unwrap()
        .insert((0, 0), encode(&chunk, registry(), biomes()));
    assert_eq!(
        save.load(0, 0, registry(), biomes()).unwrap().get(1, 70, 2),
        1
    );
    assert_eq!(
        save.load_far(0, 0, registry(), biomes())
            .unwrap()
            .get(1, 70, 2),
        1
    );
}

#[test]
fn native_backend_chunks_feed_far_loads_and_lod() {
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(MemoryBackend::default());
    let save = SaveDir::with_backend(
        root.path().to_path_buf(),
        LevelShape::OVERWORLD,
        backend.clone(),
    );
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(1, 70, 2, 1);
    chunk.lit = true;
    chunk.light_loaded = true;
    backend.seed_tag(
        "region",
        (0, 0),
        encode_rest(&chunk, registry(), biomes(), None, save.shape),
    );
    backend.chunks.lock().unwrap().insert((0, 0), chunk);
    assert_eq!(
        save.load_far(0, 0, registry(), biomes())
            .unwrap()
            .get(1, 70, 2),
        1
    );
    let assets = crate::assets::Assets {
        registry: registry().clone(),
        properties: tables().heightmaps,
        material_states: [BlockStateId(0); 6],
        blocks_fluid_flow: Default::default(),
    };
    let lod = save.lod_surfaces(0, 0, &assets, biomes()).unwrap();
    assert_eq!(lod[33].surface.unwrap().height, 71);
    assert_eq!(
        save.far_record(0, 0).unwrap().tag.get("sections"),
        Some(&Tag::List(Vec::new()))
    );
}

/// A native full chunk is decoded by its backend, never read as saved NBT, so its
/// block entities' fluid names must still be interned: an unregistered mod fluid
/// otherwise reads as an empty tank and is lost on the next save.
#[test]
fn native_backend_chunks_intern_saved_fluid_names() {
    // The unresolved-fluid table lives in the platform runtime, as in
    // `only_server_disk_records_intern_saved_fluid_names`.
    mod_platform::__private::initialize().unwrap();
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(MemoryBackend::default());
    let mut save = SaveDir::with_backend(
        root.path().to_path_buf(),
        LevelShape::OVERWORLD,
        backend.clone(),
    );
    save.enable_trusted_fluid_load();
    let name = "fixture:native_backend_saved_fluid";
    let mut chunk = Chunk::empty(0, 0);
    chunk.block_entities.push((
        (0, 64, 0),
        crate::containers::BlockEntity::Mod(Box::new(crate::containers::ModBlockEntity::new(
            "fixture:tank".into(),
            crate::containers::ModBlockEntityFields {
                nbt: Compound::from([(
                    JavaString::from("fluids"),
                    Tag::List(vec![Tag::compound([
                        ("Fluid", Tag::String(name.into())),
                        ("Amount", Tag::Int(1000)),
                    ])]),
                )]),
                items: Vec::new(),
                data: Vec::new(),
            },
        ))),
    ));
    backend.chunks.lock().unwrap().insert((0, 0), chunk);
    assert!(save.load(0, 0, registry(), biomes()).is_some());
    assert!(mod_api::__private::lookup_unresolved_fluid(name).is_some());
}

#[test]
fn encoded_rest_uses_calculated_blending_when_the_range_matches() {
    let mut chunk = Chunk::empty(0, 0);
    let mut extras = ChunkExtras::default();
    extras.root.insert(
        "blending_data".into(),
        Tag::compound([("min_section", Tag::Int(-4)), ("max_section", Tag::Int(20))]),
    );
    chunk.saved = Some(Arc::new(extras));
    let blending = BlendingData::unpack(-4, 20, Some(&[70.0; 16])).unwrap();
    let rest = encode_rest_saved(
        &chunk,
        registry(),
        biomes(),
        None,
        LevelShape::OVERWORLD,
        Some(&blending),
    );
    assert_eq!(
        rest.tag.get("blending_data").unwrap().get("heights"),
        Some(&Tag::List(vec![Tag::Float(70.0f32.to_bits()); 16]))
    );
}

#[test]
fn chunk_erase_backup_refuses_storage_it_cannot_copy() {
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(MemoryBackend::default());
    backend.seed_tag(
        "region",
        (0, 0),
        NamedTag {
            name: "".into(),
            tag: Tag::compound([("DataVersion", Tag::Int(WORLD_DATA_VERSION))]),
        },
    );
    let save = SaveDir::with_backend(root.path().to_path_buf(), LevelShape::OVERWORLD, backend);
    assert!(save.back_up_chunks(&[(0, 0)], 1, 4).is_err());
    assert!(!root.path().join("backups").exists());
}

#[test]
fn gateway_migration_leaves_backend_worlds_alone() {
    let root = tempfile::tempdir().unwrap();
    let legacy = root.path().join("horizon-end-gateways.json");
    fs::write(&legacy, b"not valid json").unwrap();
    let save = SaveDir::with_backend(
        root.path().to_path_buf(),
        LevelShape::OVERWORLD,
        Arc::new(MemoryBackend::default()),
    );
    assert_eq!(save.migrate_end_gateway_exits().unwrap(), 0);
    assert_eq!(fs::read(legacy).unwrap(), b"not valid json");
}

#[test]
fn old_chunk_bits_enumerates_backend_region_chunks() {
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(MemoryBackend::default());
    backend.seed_tag(
        "region",
        (33, 64),
        NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(3465)),
                ("xPos", Tag::Int(33)),
                ("zPos", Tag::Int(64)),
            ]),
        },
    );
    let save = SaveDir::with_backend(
        root.path().to_path_buf(),
        LevelShape::OVERWORLD,
        backend.clone(),
    );
    let bits = save.old_chunk_bits(1, 2);
    assert_eq!(bits[0] & 2, 2);
    assert_eq!(backend.region_chunk_queries.load(Ordering::Relaxed), 1);
}

/// A folder whose store could not be opened fails its reads and writes instead of falling
/// back to region files, so nothing is written over the store.
#[test]
fn a_store_that_could_not_be_opened_fails_instead_of_falling_back() {
    let root = tempfile::tempdir().unwrap();
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(1, 70, 2, 1);
    let dimension = "minecraft:overworld";
    let anvil = SaveDir::new(dimension_dir(root.path(), dimension), LevelShape::OVERWORLD);
    let record = Record::Tag(Arc::new(encode(&chunk, registry(), biomes())));
    super::write_region_records(
        &anvil.root,
        &anvil.regions,
        "region",
        None,
        &[((0, 0), &record)],
    )
    .unwrap();
    let factory: BackendFactory = Box::new(|_, _, _| Err("damaged index".into()));
    assert!(matches!(
        SaveDir::for_world_with_factory(root.path(), dimension, LevelShape::OVERWORLD, Some(&factory)),
        Err(error) if error.to_string() == "damaged index"
    ));
    // The region file is still there and untouched.
    assert_eq!(
        anvil
            .load(0, 0, registry(), biomes())
            .unwrap()
            .get(1, 70, 2),
        1
    );
}

/// A store whose write panics, as an encoding mod can.
struct PanickingStore;
impl Backend for PanickingStore {
    fn load_chunk(&self, _: i32, _: i32, _: &BackendContext<'_>) -> Result<Option<BackendChunk>> {
        Ok(None)
    }
    fn read_tag(&self, _: &str, _: i32, _: i32) -> Result<Option<NamedTag>> {
        Ok(None)
    }
    fn write_batch(
        &self,
        folder: &str,
        _: &[((i32, i32), BackendRecord<'_>)],
        _: &mut dyn FnMut((i32, i32), &std::io::Error),
    ) -> Result<()> {
        panic!("store write panic in {folder}");
    }
    fn region_chunks(&self, _: i32, _: i32) -> Result<Vec<(i32, i32)>> {
        Ok(Vec::new())
    }
}

/// A write that panics fails the flush instead of leaving it waiting forever, for its
/// own batch and for the batches queued behind it.
#[test]
fn a_panicking_write_fails_the_flush_instead_of_hanging() {
    let root = tempfile::tempdir().unwrap();
    let save = Arc::new(SaveDir::with_backend(
        root.path().to_path_buf(),
        LevelShape::OVERWORLD,
        Arc::new(PanickingStore),
    ));
    let tag = || Record::Tag(Arc::new(encode(&Chunk::empty(0, 0), registry(), biomes())));
    save.queue(Folder::Region, vec![((0, 0), tag())], false)
        .unwrap();
    save.queue(Folder::Entities, vec![((0, 0), tag())], false)
        .ok();
    let (sent, flushed) = std::sync::mpsc::channel();
    let waiting = Arc::clone(&save);
    std::thread::spawn(move || sent.send(waiting.flush().map_err(|e| e.to_string())));
    let flushed = flushed
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the flush still waits after the writer panicked");
    assert!(flushed.is_err(), "a panicked write was reported durable");
    assert_eq!(save.active_chunk_writes(), 0);
    // The queued chunk stays readable from the pending writes: it never reached the store.
    assert!(
        save.pending
            .lock()
            .unwrap()
            .contains_key(&(Folder::Region, 0, 0))
    );
}

#[test]
fn delayed_batch_cannot_overwrite_a_completed_write() {
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(MemoryBackend::default());
    let save = SaveDir::with_backend(
        root.path().to_path_buf(),
        LevelShape::OVERWORLD,
        backend.clone(),
    );
    let tag = |value| NamedTag {
        name: "".into(),
        tag: Tag::compound([("value", Tag::Int(value))]),
    };
    for folder in [Folder::Region, Folder::Entities, Folder::Poi] {
        let record = || Record::Tag(Arc::new(tag(1)));
        let older = save
            .register(
                folder,
                vec![((0, 0), record()), ((1, 0), record()), ((2, 0), record())],
                Vec::new(),
            )
            .unwrap();
        let name = folder.name();
        assert_eq!(save.read_record_raw(name, 0, 0), Some(tag(1)));

        // Pause this producer between registration and submission. Join after the other
        // producer's flush so its pending entries have already been removed.
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    save.write_records(name, vec![((0, 0), Some(tag(2))), ((1, 0), None)], true)
                        .unwrap();
                })
                .join()
                .unwrap();
        });
        save.submit(older).unwrap();
        save.flush().unwrap();
        assert_eq!(
            backend.read_tag(name, 0, 0).unwrap(),
            Some(tag(2)),
            "{name}"
        );
        assert_eq!(backend.read_tag(name, 1, 0).unwrap(), None, "{name}");
        assert_eq!(
            backend.read_tag(name, 2, 0).unwrap(),
            Some(tag(1)),
            "{name}"
        );
        assert_eq!(save.pending_writes(), 0);
    }
}

#[test]
fn upgrading_a_full_5023_chunk_bakes_the_saved_biomes_without_regenerating_blocks() {
    let world = tempfile::tempdir().unwrap();
    write_world_seed(world.path(), 42).unwrap();
    let save = SaveDir::new(
        dimension_dir(world.path(), "minecraft:overworld"),
        LevelShape::OVERWORLD,
    );
    let biomes = section_nbt::tests::test_biomes(&["plains", "forest"]);
    let section = Tag::compound([
        ("Y", Tag::Byte(0)),
        (
            "block_states",
            Tag::compound([(
                "palette",
                Tag::List(vec![Tag::compound([("id", string("minecraft:bell"))])]),
            )]),
        ),
        (
            "biomes",
            Tag::compound([
                (
                    "palette",
                    Tag::List(vec![string("minecraft:forest"), string("example:lost")]),
                ),
                ("data", Tag::LongArray(vec![1 << 21])),
            ]),
        ),
    ]);
    let old = NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(5023)),
            ("xPos", Tag::Int(0)),
            ("zPos", Tag::Int(0)),
            ("yPos", Tag::Int(-4)),
            ("Status", string("minecraft:full")),
            ("sections", Tag::List(vec![section])),
            ("example:extra", Tag::Int(37)),
        ]),
    };
    save.write_records("region", vec![((0, 0), Some(old))], true)
        .unwrap();
    let chunk = save.load(0, 0, registry(), &biomes).unwrap();
    assert!(chunk.block_biomes());
    assert_eq!(chunk.get(6, 6, 6), 1);
    assert_eq!(biomes.saved_name(chunk.biome(6, 6, 6)), "example:lost");
    assert_eq!(biomes.saved_name(chunk.biome(10, 6, 6)), "minecraft:forest");
    let saved = encode(&chunk, registry(), &biomes);
    assert_eq!(
        text(saved.tag.get("status")).as_deref(),
        Some("minecraft:full")
    );
    assert!(saved.tag.get("Status").is_none() && saved.tag.get("retrogen").is_none());
    assert_eq!(number(saved.tag.get("example:extra")), Some(37));
    let again = decode(&saved, registry(), &biomes).unwrap();
    assert_eq!(again.get(6, 6, 6), 1);
    assert_eq!(biomes.saved_name(again.biome(6, 6, 6)), "example:lost");
}

#[test]
fn a_26_4_proto_is_never_loaded_as_a_completed_chunk() {
    let mut root = encode(&Chunk::empty(0, 0), registry(), biomes());
    put(&mut root.tag, "status", string("minecraft:terrain"));
    assert!(decode(&root, registry(), biomes()).is_none());
    let proto = decode_proto(&root, registry(), biomes(), None, LevelShape::OVERWORLD).unwrap();
    assert!(!proto.decorated);
    let saved = encode_proto(&proto, registry(), biomes(), None, LevelShape::OVERWORLD);
    assert_eq!(
        text(saved.tag.get("status")).as_deref(),
        Some("minecraft:terrain")
    );
    assert!(saved.tag.get("Status").is_none());
}

#[test]
fn block_biome_saves_accept_legacy_quart_words_but_reject_bad_storage() {
    let biomes = section_nbt::tests::test_biomes(&["plains", "forest"]);
    let load = |words| {
        let tag = Tag::compound([
            (
                "palette",
                Tag::List(vec![string("minecraft:plains"), string("minecraft:forest")]),
            ),
            ("data", Tag::LongArray(words)),
        ]);
        biome_palette(&tag, &biomes, true)
    };
    let legacy = load(vec![i64::MIN]).unwrap();
    assert_eq!(legacy.strategy(), BIOME_STRATEGY);
    assert_eq!(legacy.get(63), u32::from(biomes.id("minecraft:forest")));
    assert!(load(vec![0; 63]).is_none());
    assert!(load(vec![0; 65]).is_none());
}

#[test]
fn mixed_quart_sections_are_saved_as_4096_block_biomes() {
    let biomes = section_nbt::tests::test_biomes(&["plains", "forest"]);
    let mut chunk = Chunk::empty(0, 0);
    chunk.set_biome_cell(3, 3, 3, 1);
    let saved = encode(&chunk, registry(), &biomes);
    let again = decode(&saved, registry(), &biomes).unwrap();
    assert!(again.block_biomes());
    assert_eq!(again.biome(15, -49, 15), 1);
    assert_eq!(again.biome(11, -49, 15), 0);
}

#[test]
fn no_factory_refuses_either_pending_dimension_conversion() {
    let world = tempfile::tempdir().unwrap();
    let dimension = "minecraft:overworld";
    let shape = super::LevelShape::OVERWORLD;
    let root = super::dimension_dir(world.path(), dimension);
    std::fs::create_dir_all(&root).unwrap();
    for journal in horizon_world::world_storage::DIMENSION_CONVERT_JOURNALS {
        let marker = root.join(journal);
        std::fs::create_dir(&marker).unwrap();
        let result = super::SaveDir::for_world_with_factory(world.path(), dimension, shape, None);
        let error = result
            .err()
            .expect("opened an unfinished conversion without a factory");
        assert!(
            error
                .to_string()
                .contains("unfinished chunk storage conversion")
        );
        std::fs::remove_dir(marker).unwrap();
    }
    assert!(super::SaveDir::for_world_with_factory(world.path(), dimension, shape, None).is_ok());
}

#[test]
fn save_later_on_persisted_waits_for_durable_write_and_skips_failed_or_superseded() {
    use std::sync::atomic::AtomicBool;
    use std::sync::{Condvar, Mutex};

    struct GatedBackend {
        started: Mutex<usize>,
        started_cv: Condvar,
        release: Mutex<Option<std::result::Result<(), String>>>,
        release_cv: Condvar,
    }

    impl GatedBackend {
        fn new() -> Self {
            Self {
                started: Mutex::new(0),
                started_cv: Condvar::new(),
                release: Mutex::new(None),
                release_cv: Condvar::new(),
            }
        }
        fn wait_for_write_start(&self, expected: usize) {
            let mut started = self.started.lock().unwrap();
            while *started < expected {
                started = self.started_cv.wait(started).unwrap();
            }
        }
        fn release_next(&self, result: std::result::Result<(), String>) {
            let mut release = self.release.lock().unwrap();
            *release = Some(result);
            self.release_cv.notify_all();
        }
    }

    impl Backend for GatedBackend {
        fn load_chunk(
            &self,
            _x: i32,
            _z: i32,
            _context: &BackendContext<'_>,
        ) -> Result<Option<BackendChunk>> {
            Ok(None)
        }
        fn read_tag(&self, _folder: &str, _x: i32, _z: i32) -> Result<Option<NamedTag>> {
            Ok(None)
        }
        fn write_batch(
            &self,
            folder: &str,
            records: &[((i32, i32), BackendRecord<'_>)],
            _reject: &mut dyn FnMut((i32, i32), &std::io::Error),
        ) -> Result<()> {
            if folder != "region" || records.is_empty() {
                return Ok(());
            }
            {
                let mut started = self.started.lock().unwrap();
                *started += 1;
                self.started_cv.notify_all();
            }
            let mut release = self.release.lock().unwrap();
            while release.is_none() {
                release = self.release_cv.wait(release).unwrap();
            }
            match release.take().unwrap() {
                Ok(()) => Ok(()),
                Err(msg) => Err(msg.into()),
            }
        }
        fn region_chunks(&self, _rx: i32, _rz: i32) -> Result<Vec<(i32, i32)>> {
            Ok(Vec::new())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(GatedBackend::new());
    let save = SaveDir::with_backend(
        dir.path().to_path_buf(),
        LevelShape::OVERWORLD,
        backend.clone(),
    );
    save.tables.set(Arc::new(tables())).ok().unwrap();

    // 1. Queued write must NOT invoke callback while write is still in flight,
    //    and a failed write must NEVER invoke callback.
    let failed_called = Arc::new(AtomicBool::new(false));
    let failed_flag = Arc::clone(&failed_called);
    let chunk = Arc::new(Chunk::empty(0, 0));
    save.save_later_with_poi_claims_on_persisted(
        &[chunk],
        registry(),
        biomes(),
        None,
        None,
        Some(Box::new(move || {
            failed_flag.store(true, Ordering::Release);
        })),
    )
    .unwrap();
    backend.wait_for_write_start(1);
    assert!(
        !failed_called.load(Ordering::Acquire),
        "callback must not fire while chunk write is still in flight"
    );
    assert!(save.has_pending_region_write((0, 0)));
    backend.release_next(Err("simulated disk failure".into()));
    assert!(save.flush().is_err());
    assert!(
        !failed_called.load(Ordering::Acquire),
        "callback must not fire when chunk write fails"
    );

    // 2. A fresh SaveDir: while a write for (1, 0) is blocked, queue two writes for (2, 0).
    //    The first (superseded) callback must NOT fire; only the newer one and (1, 0) fire
    //    once their writes actually complete.
    let dir2 = tempfile::tempdir().unwrap();
    let backend2 = Arc::new(GatedBackend::new());
    let save2 = SaveDir::with_backend(
        dir2.path().to_path_buf(),
        LevelShape::OVERWORLD,
        backend2.clone(),
    );
    save2.tables.set(Arc::new(tables())).ok().unwrap();

    let first_called = Arc::new(AtomicBool::new(false));
    let superseded_called = Arc::new(AtomicBool::new(false));
    let newer_called = Arc::new(AtomicBool::new(false));
    let f1 = Arc::clone(&first_called);
    let f2 = Arc::clone(&superseded_called);
    let f3 = Arc::clone(&newer_called);

    save2
        .save_later_with_poi_claims_on_persisted(
            &[Arc::new(Chunk::empty(1, 0))],
            registry(),
            biomes(),
            None,
            None,
            Some(Box::new(move || f1.store(true, Ordering::Release))),
        )
        .unwrap();
    backend2.wait_for_write_start(1);
    save2
        .save_later_with_poi_claims_on_persisted(
            &[Arc::new(Chunk::empty(2, 0))],
            registry(),
            biomes(),
            None,
            None,
            Some(Box::new(move || f2.store(true, Ordering::Release))),
        )
        .unwrap();
    save2
        .save_later_with_poi_claims_on_persisted(
            &[Arc::new(Chunk::empty(2, 0))],
            registry(),
            biomes(),
            None,
            None,
            Some(Box::new(move || f3.store(true, Ordering::Release))),
        )
        .unwrap();
    assert!(!first_called.load(Ordering::Acquire));
    assert!(!superseded_called.load(Ordering::Acquire));
    assert!(!newer_called.load(Ordering::Acquire));

    backend2.release_next(Ok(()));
    backend2.wait_for_write_start(2);
    assert!(
        first_called.load(Ordering::Acquire),
        "completed write must invoke callback"
    );
    assert!(!superseded_called.load(Ordering::Acquire));
    assert!(!newer_called.load(Ordering::Acquire));

    backend2.release_next(Ok(()));
    save2.flush().unwrap();
    assert!(
        !superseded_called.load(Ordering::Acquire),
        "superseded write must not invoke callback"
    );
    assert!(
        newer_called.load(Ordering::Acquire),
        "latest completed write must invoke callback before flush returns"
    );
    assert!(!save2.has_pending_region_write((1, 0)));
    assert!(!save2.has_pending_region_write((2, 0)));
}

#[test]
fn a_native_store_keeps_an_entity_record_without_a_list_and_reads_a_missing_one_as_empty() {
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(MemoryBackend::default());
    let save = SaveDir::with_backend(
        root.path().to_path_buf(),
        LevelShape::OVERWORLD,
        backend.clone(),
    );
    let invalid = NamedTag {
        name: "".into(),
        tag: Tag::compound([("Entities", Tag::Int(3))]),
    };
    backend.seed_tag("entities", (0, 0), invalid.clone());
    let entity = Tag::compound([("id", string("example:entity"))]);

    assert!(save.try_load_entities(0, 0).is_err());
    assert!(save.try_load_entities(1, 0).unwrap().is_empty());
    let save = Arc::new(save);
    let stream = streaming(save.clone());
    for x in [0, 1] {
        let mut chunk = Chunk::empty(x, 0);
        save.read_chunk_entities(&mut chunk);
        chunk.entities.push(entity.clone());
        stream.save_finished(chunk);
    }
    save.flush().unwrap();
    let stored = backend.read_tag("entities", 0, 0).unwrap().unwrap();
    assert_eq!(stored.tag, invalid.tag);
    assert_eq!(save.load_entities(1, 0), vec![entity]);
}

/// The bytes a region file gets decode to the record's tag, tick lists included, and the limits
/// count the ticks as they do every other tag.
#[test]
fn a_records_bytes_are_its_tag() {
    let tick = |kind: u32, x: i32| SavedTick {
        kind: TickTypeId(kind),
        pos: BlockPos::new(48 + x, 70 - x, -30),
        delay: 17 - x,
        priority: TickPriority::High,
    };
    let water = fluid_id("minecraft:water").unwrap();
    // A kind without a name saves no tick.
    for (blocks, fluids) in [
        (vec![], vec![]),
        (vec![tick(1, 0), tick(1, 1), tick(0, 2), tick(1, 3)], vec![]),
        (vec![tick(u32::MAX, 4)], vec![tick(water, 5)]),
        (
            vec![tick(1, 6), tick(u32::MAX, 7)],
            vec![tick(water, 8); 40],
        ),
    ] {
        let mut chunk = Chunk::empty(3, -2);
        chunk.set(1, 70, 2, 1);
        let mut extras = ChunkExtras {
            block_ticks: blocks,
            fluid_ticks: fluids,
            ..ChunkExtras::default()
        };
        extras.root.insert("block_ticks".into(), Tag::Int(1));
        chunk.saved = Some(Arc::new(extras));
        let encoding = Encoding {
            registry: registry().clone(),
            biomes: biomes().clone(),
            tables: Some(Arc::new(tables())),
            shape: LevelShape::OVERWORLD,
            section_palettes: None,
            block_entities: None,
            provenance: false,
        };
        let record = Record::Chunk(Arc::new(chunk), Arc::new(encoding), None);
        let tag = record.tag().unwrap();
        let limits = Limits::saved();
        let bytes = |limits| {
            record.with_bytes(limits, crate::save::Folder::Region, |bytes| {
                Ok(bytes.to_vec())
            })
        };
        let written = bytes(limits).unwrap().unwrap();
        assert_eq!(nbt::read_named(&written, limits).unwrap().0, *tag);
        let whole = nbt::write_named(&tag, limits).unwrap();
        assert_eq!(written.len(), whole.len());
        for (max_bytes, fits) in [(whole.len(), true), (whole.len() - 1, false)] {
            let limits = Limits {
                max_bytes,
                ..limits
            };
            assert_eq!(nbt::write_named(&tag, limits).is_ok(), fits);
            assert_eq!(bytes(limits).is_ok(), fits);
        }
        let nodes = (1..)
            .find(|&max_nodes| {
                nbt::write_named(
                    &tag,
                    Limits {
                        max_nodes,
                        ..limits
                    },
                )
                .is_ok()
            })
            .unwrap();
        for (max_nodes, fits) in [(nodes, true), (nodes - 1, false)] {
            assert_eq!(
                bytes(Limits {
                    max_nodes,
                    ..limits
                })
                .is_ok(),
                fits
            );
        }
    }
}
