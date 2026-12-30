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
    let _ = fs::remove_dir_all(&dir);
}
