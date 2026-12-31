//! Records past Horizon's own limits, and records that exist but cannot be read.
use super::*;

/// Past [`Limits::saved`]'s 32 MiB, and past the 1 MiB stored size that sends a record to `c.X.Z.mcc`.
fn large_chest() -> Tag {
    let mut noise = 0x2545_f491_4f6c_dd1d_u64;
    let mut incompressible = vec![0; 3 << 19];
    for byte in &mut incompressible {
        noise ^= noise << 13;
        noise ^= noise >> 7;
        noise ^= noise << 17;
        *byte = noise as u8;
    }
    let mut item = horizon_core::nbt::parse_snbt(r#"{Slot:3b,id:"minecraft:apple",count:5}"#)
        .unwrap()
        .0;
    let Tag::Compound(fields) = &mut item else {
        unreachable!()
    };
    let data = Tag::compound([
        ("noise", Tag::ByteArray(incompressible)),
        ("zeros", Tag::ByteArray(vec![0; 40 << 20])),
    ]);
    fields.insert(
        "components".into(),
        Tag::compound([("minecraft:custom_data", data)]),
    );
    item
}

#[test]
fn a_chunk_past_32_mib_loads_saves_and_loads_again() {
    let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES").map(PathBuf::from) else {
        return;
    };
    let assets = crate::assets::Assets::load(&root).expect("assets");
    let biomes = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
        root,
    ))
    .expect("biomes");
    let dir = tempfile::tempdir().unwrap();
    let chest = assets.registry.default_state("minecraft:chest").unwrap().0;
    let item = large_chest();
    let mut chunk = Chunk::empty(20, 20);
    chunk.set(1, 64, 2, chest);
    let mut record = encode(&chunk, &assets.registry, &biomes);
    let Tag::Compound(fields) = &mut record.tag else {
        unreachable!()
    };
    let block_entity = Tag::compound([
        ("id", string("minecraft:chest")),
        ("x", Tag::Int(321)),
        ("y", Tag::Int(64)),
        ("z", Tag::Int(322)),
        ("Items", Tag::List(vec![item.clone()])),
    ]);
    fields.insert("block_entities".into(), Tag::List(vec![block_entity]));
    // Written as vanilla writes it: by a `RegionFile`, with no size limit.
    fs::create_dir_all(dir.path().join("region")).unwrap();
    let mut region =
        RegionFile::open_writable(region_path(dir.path(), "region", 0, 0), true).unwrap();
    let position = ChunkPos::new(20, 20);
    let bytes = nbt::write_named(&record, Limits::chunks()).unwrap();
    let stored = ChunkRecord::from_bytes(&bytes, Compression::Zlib, 1).unwrap();
    region.write(position, &stored).unwrap();
    region.sync().unwrap();
    drop(region);
    assert!(dir.path().join("region/c.20.20.mcc").is_file());

    for pass in ["the vanilla record", "Horizon's record"] {
        let save = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
        let chunk = save
            .load(20, 20, &assets.registry, &biomes)
            .unwrap_or_else(|| panic!("{pass} did not load"));
        assert_eq!(chunk.get(1, 64, 2), chest, "{pass}");
        save.save(&[Arc::new(chunk)], &assets.registry, &biomes)
            .unwrap_or_else(|e| panic!("{pass} did not save: {e}"));
    }
    let save = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
    let saved = save.read_record("region", 20, 20).expect("a saved record");
    let Some(Tag::List(entities)) = saved.tag.get("block_entities") else {
        panic!("no block entities");
    };
    let Some(Tag::List(items)) = entities[0].get("Items") else {
        panic!("no items");
    };
    assert_eq!(items.len(), 1);
    assert!(items[0] == item, "the chest's item changed");
}

/// Makes an empty chunk where none loads.
#[cfg(unix)]
struct Empty;
#[cfg(unix)]
impl ChunkGenerator for Empty {
    type Worker = ();
    fn worker(&self) {}
    fn proto(&self, _: &mut (), x: i32, z: i32) -> crate::streaming::Proto {
        Box::new(Chunk::empty(x, z))
    }
    fn finish(&self, proto: crate::streaming::Proto) -> Chunk {
        *proto.downcast().unwrap()
    }
}

/// A record the system would not give is not written over by the chunk made in its place, but
/// is by the chunk that was read from it before. Damaged bytes are written over, as
/// `ChunkMap.handleChunkLoadFailure` makes such a chunk again.
#[cfg(unix)]
#[test]
fn a_stand_in_is_not_written_over_a_record_that_may_be_whole() {
    let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES").map(PathBuf::from) else {
        return;
    };
    let assets = crate::assets::Assets::load(&root).expect("assets");
    let biomes = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
        root,
    ))
    .expect("biomes");
    let dir = tempfile::tempdir().unwrap();
    let chest = assets.registry.default_state("minecraft:chest").unwrap().0;
    let mut original = Chunk::empty(20, 20);
    original.set(1, 64, 2, chest);
    let folder = dir.path().join("region");
    fs::create_dir_all(&folder).unwrap();
    let external = folder.join("c.20.20.mcc");
    let mut region =
        RegionFile::open_writable(region_path(dir.path(), "region", 0, 0), true).unwrap();
    let mut record = encode(&original, &assets.registry, &biomes);
    let Tag::Compound(fields) = &mut record.tag else {
        unreachable!()
    };
    // Incompressible enough to be kept outside the region file.
    let data = large_chest().get("components").unwrap().clone();
    fields.insert("test_data".into(), data);
    let bytes = nbt::write_named(&record, Limits::chunks()).unwrap();
    let stored = ChunkRecord::from_bytes(&bytes, Compression::Zlib, 1).unwrap();
    region.write(ChunkPos::new(20, 20), &stored).unwrap();
    region.sync().unwrap();
    drop(region);
    let written = fs::read(&external).unwrap();

    // A link to itself does not open for anyone, root included.
    let aside = folder.join("aside");
    let block = || {
        fs::rename(&external, &aside).unwrap();
        std::os::unix::fs::symlink(&external, &external).unwrap();
    };
    let unblock = || {
        // What a save wrote meanwhile stays.
        if external.is_symlink() {
            fs::remove_file(&external).unwrap();
            fs::rename(&aside, &external).unwrap();
        }
    };
    let (assets, biomes) = (Arc::new(assets), Arc::new(biomes));
    let open = || Persistent {
        inner: Arc::new(Empty),
        save: Arc::new(SaveDir::new(dir.path().into(), LevelShape::OVERWORLD)),
        registry: assets.clone(),
        biomes: biomes.clone(),
    };
    // As the streamer makes a chunk that does not load.
    let stand_in = |world: &Persistent<Empty>| {
        assert!(world.load(20, 20).is_none());
        let mut chunk = world.finish(world.proto(&mut (), 20, 20));
        world.read_entities(&mut chunk);
        chunk
    };
    let save = |world: &Persistent<Empty>, chunk: &Chunk, later: bool| {
        let chunks = [Arc::new(chunk.clone())];
        let saved = if later {
            world.save.save_later(&chunks, &assets.registry, &biomes)
        } else {
            world.save.save(&chunks, &assets.registry, &biomes)
        };
        saved.unwrap();
        world.save.flush().unwrap();
    };
    block();
    let world = open();
    let chunk = stand_in(&world);
    // Saved before anything reads the record again, then after a load gets it.
    save(&world, &chunk, false);
    save(&world, &chunk, true);
    unblock();
    assert!(fs::read(&external).unwrap() == written, "written over");
    assert!(world.load(20, 20).is_some());
    for later in [false, true] {
        save(&world, &chunk, later);
        assert!(fs::read(&external).unwrap() == written, "written over");
    }

    // It finishes after its players left: neither record changes, and its neighbour is saved.
    let entity = |id| Tag::compound([("id", string(id))]);
    let world = open();
    let stored = vec![entity("minecraft:cow")];
    (world.save)
        .save_entities(vec![((20, 20), stored.clone())])
        .unwrap();
    block();
    let mut late = stand_in(&world);
    assert!(late.entities == stored, "the entity record did not read");
    late.entities.push(entity("minecraft:pig"));
    let mut neighbour = Chunk::empty(21, 20);
    neighbour.set(1, 64, 2, chest);
    world.save_finished(late);
    world.save_finished(neighbour);
    world.save.flush().unwrap();
    unblock();
    let reopened = open();
    assert!(fs::read(&external).unwrap() == written, "written over");
    assert!(reopened.save.load_entities(20, 20) == stored);
    assert_eq!(reopened.load(21, 20).unwrap().get(1, 64, 2), chest);

    // Loading fails, then the record reads again before a chunk is generated for it.
    let world = open();
    block();
    assert!(world.load(20, 20).is_none());
    unblock();
    let late = world.proto(&mut (), 20, 20);
    assert!(world.finish(late).stand_in);

    // Looking once more for what another streamer saved, before a generated chunk is used.
    let world = open();
    block();
    assert!(matches!(world.load_again(20, 20), (None, true)));
    unblock();
    assert!(matches!(world.load_again(20, 20), (Some(_), false)));
    assert!(matches!(world.load_again(3, 3), (None, false)));

    // Where nothing was ever saved, only the attempt that could not tell is a stand-in: not one
    // after it, or in another streamer at the same time.
    let (region, region_aside) = (folder.join("r.0.0.mca"), folder.join("region"));
    let world = open();
    fs::rename(&region, &region_aside).unwrap();
    fs::create_dir(&region).unwrap();
    assert!(world.load(3, 3).is_none());
    let unread = world.proto(&mut (), 3, 3);
    fs::remove_dir(&region).unwrap();
    fs::rename(&region_aside, &region).unwrap();
    assert!(world.load(3, 3).is_none());
    let read = world.proto(&mut (), 3, 3);
    let finish = |proto| {
        let mut chunk = world.finish(proto);
        world.read_entities(&mut chunk);
        chunk
    };
    assert!(!finish(read).stand_in, "marked by the other's failed read");
    assert!(finish(unread).stand_in, "cleared by the other's read");

    for (later, name) in [
        (false, "minecraft:gold_block"),
        (true, "minecraft:diamond_block"),
    ] {
        let world = open();
        let mut chunk = world.load(20, 20).unwrap();
        block();
        assert!(world.load(20, 20).is_none());
        unblock();
        let edit = assets.registry.default_state(name).unwrap().0;
        chunk.set(5, 70, 5, edit);
        save(&world, &chunk, later);
        let saved = open().load(20, 20).unwrap();
        assert_eq!(saved.get(5, 70, 5), edit, "the player's edit is lost");
        assert_eq!(saved.get(1, 64, 2), chest);
    }
    fs::write(&external, b"not zlib").unwrap();
    let world = open();
    let chunk = stand_in(&world);
    save(&world, &chunk, true);
    assert!(open().load(20, 20).is_some());
}
