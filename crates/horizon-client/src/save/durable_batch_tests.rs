use super::*;

/// Many files written durably at once land as one by one would: each in place with its
/// contents, the one it replaced kept as `.dat_old`; one that can't be written fails alone.
#[test]
fn files_written_durably_at_once_land_as_one_by_one() {
    let dir = std::env::temp_dir().join(format!("durable-batch-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let tag = |n: i32| {
        let mut c = horizon_core::nbt::Compound::new();
        c.insert("n".into(), Tag::Int(n));
        Tag::Compound(c)
    };
    let path = |i: usize| dir.join(format!("p{i}.dat"));
    write_dat(&path(0), tag(-1)).unwrap();
    // A file whose folder is a file: it can't be written.
    fs::write(dir.join("blocked"), b"").unwrap();
    let mut files: Vec<_> = (0..12).map(|i| (path(i), tag(i as i32))).collect();
    files.push((dir.join("blocked").join("x.dat"), tag(99)));
    let results = write_dats_durable(files);
    assert_eq!(results.len(), 13);
    assert!(results[..12].iter().all(|r| r.is_ok()), "{results:?}");
    assert!(results[12].is_err());
    for i in 0..12 {
        let read = read_dat(&path(i)).unwrap();
        assert_eq!(read.get("n"), Some(&Tag::Int(i as i32)), "{i}");
        assert!(!dir.join(format!("p{i}.dat_new")).exists());
    }
    let old = read_dat(&dir.join("p0.dat_old")).unwrap();
    assert_eq!(old.get("n"), Some(&Tag::Int(-1)));
    let _ = fs::remove_dir_all(&dir);
}

/// No file: nothing starts and nothing is returned. Helpers that can't start (a container's
/// thread limit) leave their files to the calling thread: every file still lands, no panic.
#[test]
fn a_batch_lands_whole_when_its_helpers_cannot_start() {
    assert!(write_dats_durable_with(Vec::new(), |_| panic!("no helper for nothing")).is_empty());
    let dir = std::env::temp_dir().join(format!("durable-refused-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let tag = |n: i32| {
        let mut c = horizon_core::nbt::Compound::new();
        c.insert("n".into(), Tag::Int(n));
        Tag::Compound(c)
    };
    for refused_from in [1, 3] {
        let files: Vec<_> = (0..12)
            .map(|i| (dir.join(format!("r{refused_from}-{i}.dat")), tag(i)))
            .collect();
        let results = write_dats_durable_with(files, |k| k >= refused_from);
        assert_eq!(results.len(), 12);
        assert!(results.iter().all(|r| r.is_ok()), "{results:?}");
        for i in 0..12 {
            let read = read_dat(&dir.join(format!("r{refused_from}-{i}.dat"))).unwrap();
            assert_eq!(read.get("n"), Some(&Tag::Int(i)), "{refused_from} {i}");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bake_upgraded_biomes_handles_extreme_chunk_coords_without_overflow() {
    let dir = std::env::temp_dir().join(format!("horizon-save-extreme-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let biomes_dir = dir.join("data/minecraft/worldgen/biome");
    fs::create_dir_all(&biomes_dir).unwrap();
    fs::write(
        biomes_dir.join("plains.json"),
        r#"{"temperature": 0.8, "downfall": 0.4, "effects": {"water_color": 4159204}}"#,
    )
    .unwrap();
    let save = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
    let biomes = Biomes::load_for_server(
        &horizon_assets::resource_source::ResourceRoot::directory(dir.clone()),
    )
    .unwrap();
    let tag = Tag::compound([
        ("status", Tag::String("minecraft:noise_biomes".into())),
        (
            "retrogen",
            Tag::compound([
                (
                    "statuses_to_rerun",
                    Tag::List(vec![Tag::String("minecraft:biomes".into())]),
                ),
                ("target_status", Tag::String("minecraft:full".into())),
            ]),
        ),
    ]);
    for (cx, cz) in [(i32::MAX, i32::MIN), (i32::MIN, i32::MAX)] {
        let mut chunk = Chunk::with_layout(cx, cz, crate::chunk::ColumnLayout::default());
        save.bake_upgraded_biomes(&tag, &mut chunk, &biomes);
    }
    // The level's lowest and highest biomes reach its ends, whatever the column holds past them.
    let shape = LevelShape::NETHER;
    let save = SaveDir::new(dir.clone(), shape);
    let wastes = biomes.saved_id("minecraft:nether_wastes");
    let mut chunk = Chunk::with_layout(0, 0, shape.column());
    let blocks = || (0..256).flat_map(|y| (0..256).map(move |i| (i & 15, y, i >> 4)));
    for (x, y, z) in blocks() {
        chunk.set_biome_block(x, y, z, wastes);
    }
    save.bake_upgraded_biomes(&tag, &mut chunk, &biomes);
    for (x, y, z) in blocks() {
        assert_eq!(chunk.biome(x, y, z), wastes, "{x} {y} {z}");
    }
    // Vanilla saves such a chunk again before its block biomes are made: with the default ones.
    let palette = |id: &str| Tag::compound([("palette", Tag::List(vec![Tag::String(id.into())]))]);
    let section = |y: i8| {
        Tag::compound([
            ("Y", Tag::Byte(y)),
            ("biomes", palette("minecraft:plains")),
            ("noise_biomes", palette("minecraft:nether_wastes")),
        ])
    };
    let mut record = tag.clone();
    let Tag::Compound(fields) = &mut record else {
        unreachable!()
    };
    fields.insert(
        "DataVersion".into(),
        Tag::Int(horizon_world::WORLD_DATA_VERSION),
    );
    fields.insert("xPos".into(), Tag::Int(0));
    fields.insert("zPos".into(), Tag::Int(0));
    fields.insert("sections".into(), Tag::List((0..16).map(section).collect()));
    let record = NamedTag {
        name: "".into(),
        tag: record,
    };
    let chunk = save
        .decode_full_chunk(&record, backend_tests::registry(), &biomes)
        .expect("finished but for its biomes");
    for (x, y, z) in blocks() {
        assert_eq!(chunk.biome(x, y, z), wastes, "{x} {y} {z}");
    }
    // Across its edges the noise biomes of an unfinished neighbour count, without them the block at
    // each cell's corner. Those a Horizon build of December 2026 had moved up do not count.
    let soul = biomes.saved_id("minecraft:soul_sand_valley");
    assert_ne!(soul, biomes.saved_id("minecraft:crimson_forest"));
    // Soul sand valley where `soul` says so of a section's block, crimson forest elsewhere.
    let mixed = |soul: fn(i32) -> bool| {
        let names = ["minecraft:crimson_forest", "minecraft:soul_sand_valley"];
        let word = |word| {
            (0..64)
                .filter(|bit| soul(word * 64 + bit))
                .fold(0, |bits, bit| bits | 1 << bit)
        };
        Tag::compound([
            (
                "palette",
                Tag::List(names.map(|id| Tag::String(id.into())).into()),
            ),
            ("data", Tag::LongArray((0..64).map(word).collect())),
        ])
    };
    let corners = mixed(|block| block & 0x333 == 0);
    let valley = palette("minecraft:soul_sand_valley");
    // Only cells above the level, which read its highest block, find the forest.
    let forest_on_top = mixed(|block| block >> 8 != 15);
    let crimson = biomes.saved_id("minecraft:crimson_forest");
    let nothing: &[u16] = &[];
    for (case, per_block, top, noise, also) in [
        (
            "both",
            palette("minecraft:crimson_forest"),
            palette("minecraft:crimson_forest"),
            Some("minecraft:soul_sand_valley"),
            nothing,
        ),
        ("blocks", corners.clone(), valley.clone(), None, nothing),
        ("top", corners.clone(), forest_on_top, None, &[crimson][..]),
        // The first biome of this table.
        ("moved", corners, valley, Some("minecraft:plains"), nothing),
    ] {
        let sections = (0..16).map(|y| {
            let per_block = if y == 15 { &top } else { &per_block };
            let mut fields = vec![("Y", Tag::Byte(y)), ("biomes", per_block.clone())];
            fields.extend(noise.map(|id| ("noise_biomes", palette(id))));
            Tag::compound(fields)
        });
        let beside = NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
                ("status", Tag::String("minecraft:terrain".into())),
                ("xPos", Tag::Int(-1)),
                ("zPos", Tag::Int(0)),
                ("sections", Tag::List(sections.collect())),
            ]),
        };
        save.write_records("region", vec![((-1, 0), Some(beside))], true)
            .unwrap();
        let chunk = save
            .decode_full_chunk(&record, backend_tests::registry(), &biomes)
            .expect("finished but for its biomes");
        let made: std::collections::BTreeSet<_> =
            blocks().map(|(x, y, z)| chunk.biome(x, y, z)).collect();
        let expected = [wastes, soul].iter().chain(also).copied().collect();
        assert_eq!(made, expected, "{case}");
    }
    let _ = fs::remove_dir_all(&dir);
}
