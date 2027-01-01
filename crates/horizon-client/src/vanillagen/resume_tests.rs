//! A saved proto chunk resumed against the path that generates its terrain first and then
//! overwrites it: the same chunks, saved, decorated and finished.
use super::*;
use crate::save::{Persistent, SaveDir, SaveTables, WorldGen, encode_with};
use crate::{
    light::LightTables,
    mesher::MeshTables,
    streaming::{Streaming, WorkerContext},
    world::World,
};
use horizon_core::nbt::Limits;
use horizon_core::nbt::{NamedTag, Tag};
use horizon_world::{
    compression::Compression,
    region::{ChunkRecord, RegionFile},
};
use std::{
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};

fn region_of(grid: &mut [Option<Proto>], side: usize, x: usize, z: usize) -> [Proto; 9] {
    std::array::from_fn(|i| {
        grid[(z + i / 3 - 1) * side + x + i % 3 - 1]
            .take()
            .expect("proto")
    })
}

fn decorate(
    terrain: &VanillaTerrain,
    worker: &mut GeneratorWorker,
    grid: &mut [Option<Proto>],
    side: usize,
    (x, z): (usize, usize),
) {
    let mut region = region_of(grid, side, x, z);
    terrain.decorate(worker, &mut region);
    for (i, proto) in region.into_iter().enumerate() {
        grid[(z + i / 3 - 1) * side + x + i % 3 - 1] = Some(proto);
    }
}

struct Resources {
    root: std::path::PathBuf,
    assets: Arc<crate::assets::Assets>,
    biomes: Arc<Biomes>,
    item_data: Arc<horizon_world::item_defaults::ItemData>,
}

fn resources() -> Resources {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources"),
    );
    let assets = Arc::new(crate::assets::Assets::load(&root).expect("assets"));
    let biomes = Arc::new(
        Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
            root.clone(),
        ))
        .expect("biomes"),
    );
    let item_data = crate::test_resources::item_data(
        &root,
        horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
    )
    .expect("item data");
    Resources {
        root,
        assets,
        biomes,
        item_data,
    }
}

#[test]
#[ignore = "daily"]
fn a_resumed_proto_chunk_is_the_regenerated_one() {
    let Resources {
        root,
        assets,
        biomes,
        item_data,
    } = resources();
    // Chunks along each side of a level's square: larger for a wider comparison.
    let side: usize =
        std::env::var("HORIZON_RESUME_SIDE").map_or(5, |v| v.parse().expect("a side"));
    let tables = Arc::new(SaveTables::new(&assets));
    let (mut seen, mut changed_on_disk) = (std::collections::BTreeSet::new(), 0);
    // A data pack's build range, and a vanilla dimension's blocks and biomes in it.
    let pack_shape = |base: crate::chunk::LevelShape, min_y, height| {
        let (sky, ceiling) = (base.sky_light, base.has_ceiling);
        crate::chunk::LevelShape::new(min_y, height, height, sky, ceiling).expect("a range")
    };
    for (dimension, shape, origin) in [
        (
            "minecraft:overworld",
            crate::chunk::LevelShape::OVERWORLD,
            (-3, -3),
        ),
        (
            "minecraft:the_nether",
            crate::chunk::LevelShape::NETHER,
            (40, 7),
        ),
        ("minecraft:the_end", crate::chunk::LevelShape::END, (70, -2)),
        ("minecraft:the_end", crate::chunk::LevelShape::END, (-2, 0)),
        (
            "minecraft:overworld",
            pack_shape(crate::chunk::LevelShape::OVERWORLD, -32, 288),
            (-3, -3),
        ),
        (
            "minecraft:the_nether",
            pack_shape(crate::chunk::LevelShape::NETHER, 32, 128),
            (40, 7),
        ),
        (
            "minecraft:the_end",
            pack_shape(crate::chunk::LevelShape::END, -128, 512),
            (-2, 0),
        ),
    ] {
        let mut overrides = WorldgenOverrides::default();
        let range = serde_json::json!({"min_y": shape.min_y, "height": shape.height});
        let types = horizon_world::worldgen::overrides::DIMENSION_TYPES;
        overrides.set(types, dimension, range.to_string());
        // Placing a structure piece changes it (a mineshaft corridor places its spawner once), and
        // a generator keeps its pieces: each way of loading gets its own, as after a restart.
        let new_terrain = || {
            Arc::new(
                VanillaTerrain::for_world_with_settings(
                    TerrainResources {
                        data: None,
                        dir: &root.join("worldgen"),
                        registry: &assets.registry,
                        biomes: &biomes,
                        item_data: &item_data,
                    },
                    &overrides,
                    12345,
                    WorldGen::preset_from_settings(None),
                    dimension,
                    true,
                    None,
                    None,
                )
                .expect("terrain"),
            )
        };
        let [terrain, old, new] = [new_terrain(), new_terrain(), new_terrain()];
        assert_eq!(terrain.generator.level(), (shape.min_y, shape.height));
        let folder = tempfile::tempdir().expect("folder");
        let save = Arc::new(SaveDir::new(folder.path().into(), shape));
        let _ = save.tables.set(tables.clone());
        let persistent = |inner: &Arc<VanillaTerrain>| Persistent {
            inner: inner.clone(),
            save: save.clone(),
            registry: assets.clone(),
            biomes: biomes.clone(),
        };
        let generator = persistent(&terrain);
        let mut fresh_worker = generator.worker();
        let at: Vec<(i32, i32)> = (0..side * side)
            .map(|i| (origin.0 + (i % side) as i32, origin.1 + (i / side) as i32))
            .collect();

        // One half is decorated before the save, so the records are of both statuses, and the
        // undecorated ones beside it hold what their neighbours' features wrote into them.
        let mut grid: Vec<Option<Proto>> = at
            .iter()
            .map(|&(x, z)| Some(terrain.proto(&mut fresh_worker, x, z)))
            .collect();
        for z in 1..side - 1 {
            for x in 1..side / 2 {
                decorate(&terrain, &mut fresh_worker, &mut grid, side, (x, z));
            }
        }
        let protos: Vec<&Proto> = grid.iter().flatten().collect();
        generator.save_protos(&protos);
        let generator = persistent(&new);
        // Both workers come from a `Persistent`, which hands the generator the saved starts.
        let mut worker = persistent(&old).worker();
        let mut new_worker = generator.worker();

        let mut regenerated = Vec::new();
        let mut resumed = Vec::new();
        for &(x, z) in &at {
            let load = || {
                save.load_proto(x, z, &assets.registry, &biomes)
                    .expect("saved proto chunk")
            };
            let mut proto = old.proto(&mut worker, x, z);
            old.restore_proto(&mut proto, load());
            regenerated.push(Some(proto));
            assert!(
                new.resume_proto(&mut new_worker, &load()).is_some(),
                "{dimension} {x} {z}: resumed"
            );
            resumed.push(Some(generator.proto(&mut new_worker, x, z)));
        }

        let record = |terrain: &VanillaTerrain, proto: &Option<Proto>| -> NamedTag {
            let saved = terrain
                .saved_proto(proto.as_ref().expect("proto"))
                .expect("saved form");
            crate::save::encode_proto(&saved, &assets.registry, &biomes, Some(&tables), shape)
        };
        for (i, &(x, z)) in at.iter().enumerate() {
            let expected = record(&old, &regenerated[i]);
            let got = record(&new, &resumed[i]);
            assert_eq!(got, expected, "{dimension} {x} {z}");
            collect_strings(&got.tag, &mut seen);
            let stored = save.read_record("region", x, z).expect("record");
            changed_on_disk += usize::from(got != stored);
            // Builds of December 2026 saved the biomes of a chunk they had loaded too high, and
            // higher again each time: from the level's floor, counted from the column's.
            let moved = (shape.min_y - shape.column().min_y()) as usize / 16;
            let all = shape.section_count().checked_div(moved);
            for times in all.into_iter().flat_map(|all| [1, 2, all]) {
                let mut saved = save
                    .load_proto(x, z, &assets.registry, &biomes)
                    .expect("saved proto chunk");
                let noise = saved.noise_biomes.as_mut().expect("noise biomes");
                let filler = PalettedContainer::new(BIOME_STRATEGY, 0);
                noise.splice(0..0, vec![filler; moved * times]);
                noise.truncate(shape.section_count());
                // The same noise biomes under block biomes made from them, by a generator since
                // replaced: nothing to repair.
                let sound = noise.clone();
                let mut replaced = save
                    .load_proto(x, z, &assets.registry, &biomes)
                    .expect("saved proto chunk");
                replaced.noise_biomes = Some(sound.clone());
                let above = (shape.min_y - replaced.column.min_y()) as usize / 16;
                let sections = replaced.column.sections.iter_mut().skip(above);
                for (section, noise) in sections.zip(&sound) {
                    Arc::make_mut(section).biomes =
                        PalettedContainer::new(BLOCK_BIOME_STRATEGY, noise.get(0));
                }
                let mut proto = new
                    .resume_proto(&mut new_worker, &replaced)
                    .expect("resumed");
                new.restore_proto(&mut proto, replaced);
                let kept = new.saved_proto(&proto).expect("saved form").noise_biomes;
                assert_eq!(kept, Some(sound), "{dimension} {x} {z}, {times}");
                let mut proto = new.resume_proto(&mut new_worker, &saved).expect("resumed");
                new.restore_proto(&mut proto, saved);
                let repaired = record(&new, &Some(proto));
                assert_eq!(repaired, stored, "{dimension} {x} {z}, moved {times} times");
            }
            // Biomes the generator no longer makes stay, over the same filler too.
            let mut saved = save
                .load_proto(x, z, &assets.registry, &biomes)
                .expect("saved proto chunk");
            let gone = biomes.saved_id("test:gone").into();
            let noise: Vec<_> = (0..shape.section_count())
                .map(|i| PalettedContainer::new(BIOME_STRATEGY, if i < moved { 0 } else { gone }))
                .collect();
            saved.noise_biomes = Some(noise.clone());
            let mut proto = new.resume_proto(&mut new_worker, &saved).expect("resumed");
            new.restore_proto(&mut proto, saved);
            let kept = new.saved_proto(&proto).expect("saved form").noise_biomes;
            assert_eq!(kept, Some(noise), "{dimension} {x} {z}");
        }
        for z in 1..side - 1 {
            for x in side / 2..side - 1 {
                decorate(&terrain, &mut fresh_worker, &mut grid, side, (x, z));
                decorate(&old, &mut worker, &mut regenerated, side, (x, z));
                decorate(&new, &mut new_worker, &mut resumed, side, (x, z));
            }
        }
        for (i, (a, b)) in regenerated.into_iter().zip(resumed).enumerate() {
            let a = old.finish(a.expect("proto"));
            let b = new.finish(b.expect("proto"));
            let full = |c: &Chunk| encode_with(c, &assets.registry, &biomes, Some(&tables), shape);
            assert_eq!(full(&b), full(&a), "{dimension} {:?}", at[i]);
            assert_eq!(format!("{:?}", b.entities), format!("{:?}", a.entities));
            // Both paths read the same record: the chunk that was never saved is the one to match.
            let fresh = terrain.finish(grid[i].take().unwrap());
            for y in shape.min_y..shape.min_y + shape.height {
                for z in 0..16 {
                    for x in 0..16 {
                        assert_eq!(
                            b.biome(x, y, z),
                            fresh.biome(x, y, z),
                            "{dimension} {:?} at {x} {y} {z}",
                            at[i]
                        );
                        assert_eq!(
                            b.block(x, y, z),
                            fresh.block(x, y, z),
                            "{dimension} {:?} at {x} {y} {z}",
                            at[i]
                        );
                    }
                }
            }
        }
    }
    eprintln!("{changed_on_disk} records differ from the stored ones; saw {seen:?}");
    assert_eq!(changed_on_disk, 0, "saved again");
    // What the comparison is worth: these have to be among the chunks.
    for name in [
        "minecraft:water",
        "minecraft:lava",
        "minecraft:cave_air",
        "minecraft:mineshaft",
    ] {
        assert!(seen.contains(name), "no {name} in the compared chunks");
    }
}

/// A chunk from before 1.18 as the datafixer leaves it: `empty`, with its blocks and a retrogen.
fn old_record(
    registry: &BlockRegistry,
    biomes: &Biomes,
    shape: crate::chunk::LevelShape,
) -> NamedTag {
    let state = |name: &str| registry.default_state(name).expect(name).0;
    let mut column = Chunk::empty(0, 0);
    for x in 0..16 {
        for z in 0..16 {
            column.set(x, 0, z, state("minecraft:bedrock"));
            for y in 1..48 {
                column.set(x, y, z, state("minecraft:stone"));
            }
        }
    }
    // A dug-out room, a block no generation would put there, and a chest.
    for x in 4..8 {
        for y in 8..11 {
            for z in 4..8 {
                column.set(x, y, z, state("minecraft:air"));
            }
        }
    }
    column.set(2, 40, 2, state("minecraft:diamond_block"));
    column.set(3, 40, 3, state("minecraft:chest"));
    let mut record = encode_with(&column, registry, biomes, None, shape);
    let Tag::Compound(root) = &mut record.tag else {
        panic!("a compound");
    };
    let string = |s: &str| Tag::String(s.into());
    let int = |v: i32| Tag::Int(v);
    let statuses = [
        "structure_starts",
        "structure_references",
        "noise_biomes",
        "biomes",
        "terrain",
        "features",
        "initialize_light",
        "light",
        "spawn",
    ];
    for (key, value) in [
        ("status", string("minecraft:empty")),
        (
            "retrogen",
            Tag::compound([
                ("target_status", string("minecraft:spawn")),
                (
                    "statuses_to_rerun",
                    Tag::List(
                        statuses
                            .iter()
                            .map(|s| string(&format!("minecraft:{s}")))
                            .collect(),
                    ),
                ),
                ("has_below_zero_retrogen", Tag::Byte(1)),
                // Column x 0, z 0 had no bedrock floor.
                ("missing_bedrock", Tag::LongArray(vec![1])),
            ]),
        ),
        (
            "blending_data",
            Tag::compound([("min_section", int(0)), ("max_section", int(16))]),
        ),
        (
            "block_entities",
            Tag::List(vec![Tag::compound([
                ("id", string("minecraft:chest")),
                ("x", int(3)),
                ("y", int(40)),
                ("z", int(3)),
                (
                    "Items",
                    Tag::List(vec![Tag::compound([
                        ("Slot", Tag::Byte(0)),
                        ("id", string("minecraft:emerald")),
                        ("count", int(7)),
                    ])]),
                ),
            ])]),
        ),
        (
            "entities",
            Tag::List(vec![Tag::compound([
                ("id", string("minecraft:armor_stand")),
                (
                    "Pos",
                    Tag::List(
                        [5.5_f64, 8.0, 5.5]
                            .into_iter()
                            .map(|v| Tag::Double(v.to_bits()))
                            .collect(),
                    ),
                ),
            ])]),
        ),
    ] {
        root.insert(key.into(), value);
    }
    record
}

#[test]
#[ignore = "daily"]
fn an_old_chunk_keeps_its_blocks_and_gains_the_ground_below() {
    let Resources {
        root,
        assets,
        biomes,
        item_data,
    } = resources();
    let shape = crate::chunk::LevelShape::OVERWORLD;
    let terrain = Arc::new(
        VanillaTerrain::for_world_with_settings(
            TerrainResources {
                data: None,
                dir: &root.join("worldgen"),
                registry: &assets.registry,
                biomes: &biomes,
                item_data: &item_data,
            },
            &WorldgenOverrides::default(),
            12345,
            WorldGen::preset_from_settings(None),
            "minecraft:overworld",
            true,
            None,
            None,
        )
        .expect("terrain"),
    );
    let folder = tempfile::tempdir().expect("folder");
    let save = Arc::new(SaveDir::new(folder.path().into(), shape));
    let _ = save.tables.set(Arc::new(SaveTables::new(&assets)));
    std::fs::create_dir_all(folder.path().join("region")).expect("folder");
    let record = old_record(&assets.registry, &biomes, shape);
    let mut region =
        RegionFile::open_writable(folder.path().join("region/r.0.0.mca"), true).expect("region");
    region
        .write(
            ChunkPos::new(0, 0),
            &ChunkRecord::from_nbt(&record, Compression::Zlib, 0, Limits::saved()).expect("record"),
        )
        .expect("write");
    drop(region);
    let generator = Persistent {
        inner: terrain,
        save: save.clone(),
        registry: assets.clone(),
        biomes: biomes.clone(),
    };
    let mut worker = generator.worker();
    let mut around: [Proto; 9] =
        std::array::from_fn(|i| generator.proto(&mut worker, i as i32 % 3 - 1, i as i32 / 3 - 1));
    generator.decorate(&mut worker, &mut around);
    let [_, _, _, _, center, ..] = around;
    let chunk = generator.finish(center);
    assert!(chunk.fresh, "it has to be saved");
    assert!(
        chunk.no_original_mobs,
        "no original mobs on an upgrading chunk"
    );
    generator.save_finished(chunk);

    let saved = save.read_record("region", 0, 0).expect("record").tag;
    assert_eq!(
        saved.get("status"),
        Some(&Tag::String("minecraft:full".into()))
    );
    assert_eq!(saved.get("retrogen"), None);
    assert!(saved.get("blending_data").is_some());
    let chunk = save
        .load(0, 0, &assets.registry, &biomes)
        .expect("full chunk");
    let name = |x, y, z| {
        let id = chunk.block(x, y, z);
        assets.registry.state(id).expect("state").name.to_string()
    };
    for x in 4..8 {
        for y in 8..11 {
            for z in 4..8 {
                assert_eq!(name(x, y, z), "minecraft:air", "the room at {x} {y} {z}");
            }
        }
    }
    assert_eq!(name(2, 40, 2), "minecraft:diamond_block");
    assert_eq!(name(3, 40, 3), "minecraft:chest");
    assert_eq!(name(8, 47, 8), "minecraft:stone");
    assert_eq!(name(8, 0, 8), "minecraft:deepslate", "the old bedrock");
    assert_eq!(name(8, -64, 8), "minecraft:bedrock", "the new floor");
    assert!(
        (-63..0).all(|y| name(0, y, 0) == "minecraft:air"),
        "the hole"
    );
    let ground = (-63..0)
        .filter(|&y| name(8, y, 8) != "minecraft:air")
        .count();
    assert!(ground > 32, "ground below y 0: {ground}");
    let chest = saved.get("block_entities").expect("block entities");
    assert!(
        format!("{chest:?}").contains(&format!("{:?}", Tag::String("minecraft:emerald".into())))
    );
    let entities = save.try_load_entities(0, 0).expect("entities");
    assert_eq!(entities.len(), 1, "{entities:?}");
}

/// An overworld generator over a save holding `record` as chunk 0, 0.
fn saved_world(
    record: &NamedTag,
    resources: &Resources,
) -> (tempfile::TempDir, Arc<SaveDir>, Persistent<VanillaTerrain>) {
    let Resources {
        root,
        assets,
        biomes,
        item_data,
    } = resources;
    let shape = crate::chunk::LevelShape::OVERWORLD;
    let terrain = VanillaTerrain::for_world_with_settings(
        TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: &assets.registry,
            biomes,
            item_data,
        },
        &WorldgenOverrides::default(),
        12345,
        WorldGen::preset_from_settings(None),
        "minecraft:overworld",
        true,
        None,
        None,
    )
    .expect("terrain");
    let folder = tempfile::tempdir().expect("folder");
    // Where the datafixer reads the dimension from.
    let region = folder.path().join("dimensions/minecraft/overworld/region");
    let save = Arc::new(SaveDir::new(region.parent().unwrap().into(), shape));
    let _ = save.tables.set(Arc::new(SaveTables::new(assets)));
    std::fs::create_dir_all(&region).expect("folder");
    let mut region = RegionFile::open_writable(region.join("r.0.0.mca"), true).expect("region");
    region
        .write(
            ChunkPos::new(0, 0),
            &ChunkRecord::from_nbt(record, Compression::Zlib, 0, Limits::saved()).expect("record"),
        )
        .expect("write");
    drop(region);
    let generator = Persistent {
        inner: Arc::new(terrain),
        save: save.clone(),
        registry: assets.clone(),
        biomes: biomes.clone(),
    };
    (folder, save, generator)
}

fn worker_context(resources: &Resources) -> Arc<WorkerContext> {
    let Resources {
        root,
        assets,
        biomes,
        ..
    } = resources;
    let render = Arc::new(
        assets
            .reload(&horizon_assets::resource_source::ResourceRoot::directory(
                root.clone(),
            ))
            .expect("render assets"),
    );
    let facts = crate::blocks::BlockFacts::load(root, &assets.registry).expect("facts");
    let visibility = crate::models::load_visibility(root, &assets.registry).expect("visibility");
    Arc::new(WorkerContext {
        tables: Arc::new(
            MeshTables::new(assets, &render, &facts, visibility, None).expect("mesh tables"),
        ),
        light: Arc::new(LightTables::load(root, &assets.registry, &facts).expect("light")),
        biomes: biomes.clone(),
        assets: assets.clone(),
        render: render.clone(),
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
    })
}

/// Streams around chunk 0, 0 until it is installed: its armour stands as the game gets them.
fn stream_in<G: ChunkGenerator>(
    generator: Arc<G>,
    context: Arc<WorkerContext>,
) -> (Streaming, World, Vec<Tag>) {
    let mut streaming = Streaming::new(generator, context, 4);
    streaming.radius = 1;
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let deadline = Instant::now() + Duration::from_secs(120);
    while !world.chunks.contains_key(&(0, 0)) {
        assert!(Instant::now() < deadline, "chunk 0, 0 never loaded");
        streaming.update(&mut world);
        std::thread::sleep(Duration::from_millis(5));
    }
    let stands = std::mem::take(&mut world.loaded_entities)
        .into_iter()
        .filter(|(key, _)| *key == (0, 0))
        .flat_map(|(_, entities)| entities)
        .map(|entity| entity.into_parts().0)
        .filter(|tag| tag.get("id") == Some(&Tag::String("minecraft:armor_stand".into())))
        .collect();
    (streaming, world, stands)
}

/// Moves the view away until the streamer unloads chunk 0, 0. As in the game, `save` runs once
/// the unload is planned and the world still holds the chunk.
fn stream_out(streaming: &mut Streaming, world: &mut World, mut save: impl FnMut(&World)) {
    streaming.center = (1000, 1000);
    let deadline = Instant::now() + Duration::from_secs(60);
    while world.chunks.contains_key(&(0, 0)) {
        assert!(Instant::now() < deadline, "chunk 0, 0 never unloaded");
        let plan = streaming.plan_update(world);
        if plan.planned_unloads().contains(&(0, 0)) {
            save(world);
        }
        streaming.finish_update(world, plan);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Holds chunk 0, 0 in its finishing job until the test lets it go.
struct Held {
    chunk: Chunk,
    entered: Mutex<mpsc::Sender<()>>,
    release: Mutex<mpsc::Receiver<()>>,
    saves: Persistent<VanillaTerrain>,
}
impl ChunkGenerator for Held {
    type Worker = ();
    fn worker(&self) {}
    fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
        Box::new((x, z))
    }
    fn finish(&self, proto: Proto) -> Chunk {
        let (x, z) = *proto.downcast_ref::<(i32, i32)>().expect("position");
        if (x, z) != (0, 0) {
            return Chunk::empty(x, z);
        }
        self.entered.lock().unwrap().send(()).expect("test waits");
        let _ = self
            .release
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(60));
        self.chunk.clone()
    }
    fn save_finished(&self, chunk: Chunk) {
        self.saves.save_finished(chunk);
    }
}

#[test]
#[ignore = "daily"]
fn an_upgraded_chunk_is_saved_when_it_finishes_out_of_range_or_unloads() {
    let resources = resources();
    let context = worker_context(&resources);
    let record = old_record(
        &resources.assets.registry,
        &resources.biomes,
        crate::chunk::LevelShape::OVERWORLD,
    );

    // Installed, then unloaded before any save: the game writes a dirty chunk and, dirty or
    // not, the entities it held.
    let (_folder, save, generator) = saved_world(&record, &resources);
    let generator = Arc::new(generator);
    let (mut streaming, mut world, stands) = stream_in(generator.clone(), context.clone());
    assert_eq!(stands.len(), 1);
    let mut saves = 0;
    stream_out(&mut streaming, &mut world, |world| {
        saves += 1;
        if world.modified.contains(&(0, 0)) {
            let chunk = world.chunks.get(&(0, 0)).expect("still loaded").clone();
            save.save_later(&[chunk], &resources.assets.registry, &resources.biomes)
                .expect("chunk");
        }
        save.save_entities(vec![((0, 0), stands.clone())])
            .expect("entities");
    });
    assert_eq!(saves, 1, "planned once, while loaded");
    let (_, world, stands) = stream_in(generator.clone(), context.clone());
    assert_eq!(stands.len(), 1, "reloading duplicated the armour stand");
    let state = |name: &str| resources.assets.registry.default_state(name).expect(name).0;
    let chunk = world.chunks.get(&(0, 0)).expect("reloaded");
    assert_eq!(chunk.get(2, 40, 2), state("minecraft:diamond_block"));

    // The player leaves while it is being finished.
    let mut worker = generator.worker();
    let (_folder, save, fresh) = saved_world(&record, &resources);
    let mut around: [Proto; 9] =
        std::array::from_fn(|i| fresh.proto(&mut worker, i as i32 % 3 - 1, i as i32 / 3 - 1));
    fresh.decorate(&mut worker, &mut around);
    let [_, _, _, _, center, ..] = around;
    let (entered, finishing) = mpsc::channel();
    let (let_go, release) = mpsc::channel();
    let held = Arc::new(Held {
        chunk: fresh.finish(center),
        entered: Mutex::new(entered),
        release: Mutex::new(release),
        saves: fresh,
    });
    let mut streaming = Streaming::new(held.clone(), context, 4);
    streaming.radius = 1;
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let deadline = Instant::now() + Duration::from_secs(60);
    while finishing.try_recv().is_err() {
        assert!(Instant::now() < deadline, "chunk 0, 0 never finished");
        streaming.update(&mut world);
        std::thread::sleep(Duration::from_millis(5));
    }
    streaming.center = (1000, 1000);
    streaming.update(&mut world);
    let_go.send(()).expect("worker waits");
    // The record is still the old one, which is not a full chunk, until this one is written.
    let read = || {
        let chunk = save.load(0, 0, &resources.assets.registry, &resources.biomes)?;
        let entities = save.try_load_entities(0, 0).expect("entities");
        (!entities.is_empty()).then_some((chunk, entities))
    };
    let (chunk, entities) = loop {
        if let Some(read) = read() {
            break read;
        }
        assert!(Instant::now() < deadline, "the upgraded chunk was dropped");
        streaming.update(&mut world);
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(chunk.get(2, 40, 2), state("minecraft:diamond_block"));
    assert_eq!(chunk.get(5, 9, 5), state("minecraft:air"));
    assert_eq!(entities.len(), 1, "{entities:?}");
}

#[test]
#[ignore = "daily"]
fn a_restored_upgrade_keeps_its_structures_and_ends_at_its_target() {
    let resources = resources();
    let village: (Arc<str>, (i32, i32)) = ("minecraft:village_plains".into(), (3, -2));
    let mineshaft = Tag::compound([
        ("id", Tag::String("minecraft:mineshaft".into())),
        ("ChunkX", Tag::Int(0)),
        ("ChunkZ", Tag::Int(0)),
        ("references", Tag::Int(0)),
        ("Children", Tag::List(Vec::new())),
    ]);
    let structures = Tag::compound([
        (
            "References",
            Tag::compound([(
                "minecraft:village_plains",
                Tag::LongArray(vec![3 | -2 << 32]),
            )]),
        ),
        (
            "starts",
            Tag::compound([("minecraft:mineshaft", mineshaft.clone())]),
        ),
    ]);
    // Finished, saved and read again, it still has both.
    let kept = |save: &SaveDir, generator: &Persistent<VanillaTerrain>, chunk: Chunk| {
        assert!(chunk.structure_refs.contains(&village), "the reference");
        generator.save_finished(chunk);
        let read = save
            .load(0, 0, &resources.assets.registry, &resources.biomes)
            .expect("saved as full");
        assert!(read.structure_refs.contains(&village), "the reference");
        let record = save.raw_chunk(0, 0).expect("record");
        let starts = record.tag.get("structures").and_then(|s| s.get("starts"));
        let start = starts.and_then(|s| s.get("minecraft:mineshaft"));
        assert_eq!(start, Some(&mineshaft));
    };
    let record = |status: &str, retrogen: Option<Tag>| {
        let mut record = old_record(
            &resources.assets.registry,
            &resources.biomes,
            crate::chunk::LevelShape::OVERWORLD,
        );
        let Tag::Compound(root) = &mut record.tag else {
            panic!("a compound");
        };
        root.insert("status".into(), Tag::String(status.into()));
        root.insert("structures".into(), structures.clone());
        match retrogen {
            Some(retrogen) => root.insert("retrogen".into(), retrogen),
            None => root.remove(&"retrogen".into()),
        };
        record
    };

    // Saved between a target of `terrain` and its decoration: no retrogen is left.
    let (_folder, save, generator) = saved_world(&record("minecraft:terrain", None), &resources);
    let mut worker = generator.worker();
    let mut around: [Proto; 9] =
        std::array::from_fn(|i| generator.proto(&mut worker, i as i32 % 3 - 1, i as i32 / 3 - 1));
    generator.decorate(&mut worker, &mut around);
    let [_, _, _, _, center, ..] = around;
    kept(&save, &generator, generator.finish(center));

    // Rewound to its noise biomes by the datafixer. The save has no seed, so its zoom is seed 0's.
    let zoom = horizon_core::biome::BiomeZoom::new(horizon_core::biome::obfuscate_seed(0));
    let [desert, plains] = ["minecraft:desert", "minecraft:plains"].map(|b| resources.biomes.id(b));
    // Desert in the two western quarts of every row, plains in the two eastern ones.
    let halves = Tag::compound([
        (
            "palette",
            Tag::List(
                ["minecraft:desert", "minecraft:plains"]
                    .map(|name| Tag::String(name.into()))
                    .to_vec(),
            ),
        ),
        (
            "data",
            Tag::LongArray(vec![0xCCCC_CCCC_CCCC_CCCC_u64 as i64]),
        ),
    ]);
    for (target, rerun, decorated) in [
        // An upgrade that ends at features, already past them.
        (
            "minecraft:features",
            &["minecraft:biomes", "minecraft:initialize_light"][..],
            true,
        ),
        // One that ends with its light, still to come.
        (
            "minecraft:light",
            &["minecraft:biomes", "minecraft:light"][..],
            true,
        ),
        // Only its biomes to bake, and its features still to come.
        ("minecraft:terrain", &["minecraft:biomes"][..], false),
    ] {
        let name = |status: &str| Tag::String(status.into());
        let retrogen = Tag::compound([
            ("target_status", name(target)),
            (
                "statuses_to_rerun",
                Tag::List(rerun.iter().copied().map(name).collect()),
            ),
        ]);
        let mut record = record("minecraft:noise_biomes", Some(retrogen));
        let Some(Tag::List(sections)) = record.tag.get_mut("sections") else {
            panic!("sections");
        };
        for section in sections {
            let Tag::Compound(section) = section else {
                panic!("a section");
            };
            section.remove(&"biomes".into());
            section.insert("noise_biomes".into(), halves.clone());
        }
        let (_folder, save, generator) = saved_world(&record, &resources);
        let mut worker = generator.worker();
        let mut around: [Proto; 9] = std::array::from_fn(|i| {
            generator.proto(&mut worker, i as i32 % 3 - 1, i as i32 / 3 - 1)
        });
        if !decorated {
            generator.decorate(&mut worker, &mut around);
        }
        let [_, _, _, _, center, ..] = around;
        let chunk = generator.finish(center);
        assert!(!chunk.no_original_mobs, "original mobs after the upgrade");
        for y in -64..320 {
            for (x, z) in (2..14).flat_map(|x| (2..14).map(move |z| (x, z))) {
                let block = horizon_core::position::BlockPos::new(x, y, z);
                let [quart, ..] = zoom.quart_at_block(block);
                let expected = if quart < 2 { desert } else { plains };
                assert_eq!(chunk.biome(x, y, z), expected, "{target}: at {x} {y} {z}");
            }
        }
        kept(&save, &generator, chunk);
    }
}

#[test]
#[ignore = "daily"]
fn an_old_chunk_without_blocks_gets_new_biomes() {
    let resources = resources();
    // As 1.16.5 saved a chunk with only its biomes chosen: mushroom fields, here.
    let level = Tag::compound([
        ("xPos", Tag::Int(0)),
        ("zPos", Tag::Int(0)),
        ("Status", Tag::String("biomes".into())),
        ("Biomes", Tag::IntArray(vec![14; 1024])),
        ("Sections", Tag::List(Vec::new())),
    ]);
    let record = NamedTag {
        name: Default::default(),
        tag: Tag::compound([("DataVersion", Tag::Int(2586)), ("Level", level)]),
    };
    let (_folder, save, _) = saved_world(&record, &resources);
    let kept = save.saved_noise_biomes(0, 0, &resources.assets.registry, &resources.biomes);
    assert!(kept.is_some(), "no biomes in the upgraded record");
    let [chunk, _] = generated_with_east(&record, &resources, true);
    let [fresh, _] = generated_with_east(&record, &resources, false);
    for y in -64..320 {
        for (x, z) in (0..16).flat_map(|x| (0..16).map(move |z| (x, z))) {
            let name = |chunk: &Chunk| resources.biomes.get(chunk.biome(x, y, z)).name.clone();
            assert_eq!(name(&chunk), name(&fresh), "at {x} {y} {z}");
        }
    }
}

/// Chunk 0, 0 of `record`'s world, or of the same world without that save, and the new chunk
/// east of it.
fn generated_with_east(record: &NamedTag, resources: &Resources, saved: bool) -> [Chunk; 2] {
    let (folder, save, generator) = saved_world(record, resources);
    if !saved {
        let region = folder.path().join("dimensions/minecraft/overworld/region");
        std::fs::remove_file(region.join("r.0.0.mca")).expect("no save");
    }
    let old = crate::old_world::SavedOldWorld::new(
        save,
        resources.assets.clone(),
        resources.biomes.clone(),
        generator.inner.generator_data().clone(),
    );
    generator.inner.set_old_world(Arc::new(old));
    let mut worker = generator.worker();
    let mut around: [Proto; 9] =
        std::array::from_fn(|i| generator.proto(&mut worker, i as i32 % 3 - 1, i as i32 / 3 - 1));
    generator.decorate(&mut worker, &mut around);
    let [_, _, _, _, center, east, ..] = around;
    [generator.finish(center), generator.finish(east)]
}

/// Makes every saved biome of `record` mushroom fields, which the seed has nowhere near.
fn use_mushroom_fields(record: &mut NamedTag) {
    let Some(Tag::List(sections)) = record.tag.get_mut("sections") else {
        panic!("sections");
    };
    for section in sections {
        let Tag::Compound(section) = section else {
            panic!("a section");
        };
        let palette = Tag::List(vec![Tag::String("minecraft:mushroom_fields".into())]);
        section.remove(&"biomes".into());
        section.insert("noise_biomes".into(), Tag::compound([("palette", palette)]));
    }
}

/// The biome of every block of a chunk, by y, z and x.
fn biome_names(chunk: &Chunk, biomes: &Biomes) -> Vec<String> {
    (-64..320)
        .flat_map(|y| (0..256).map(move |i| (i & 15, y, i >> 4)))
        .map(|(x, y, z)| biomes.get(chunk.biome(x, y, z)).name.clone())
        .collect()
}

/// Saved blocks are upgraded with their saved biomes even when the retrogen is unreadable, and
/// the new land beside them reads the same ones. Without blocks both are new.
#[test]
#[ignore = "daily"]
fn an_unreadable_retrogen_upgrades_only_saved_blocks() {
    let resources = resources();
    let (registry, biomes) = (&resources.assets.registry, &resources.biomes);
    let record = |blocks: bool, readable: bool| {
        let mut record = old_record(registry, biomes, crate::chunk::LevelShape::OVERWORLD);
        use_mushroom_fields(&mut record);
        let Tag::Compound(root) = &mut record.tag else {
            panic!("a compound");
        };
        if !readable {
            root.insert("retrogen".into(), Tag::Compound(Default::default()));
        }
        let Some(Tag::List(sections)) = root.get_mut(&"sections".into()) else {
            panic!("sections");
        };
        for section in sections {
            let Tag::Compound(section) = section else {
                panic!("a section");
            };
            if !blocks {
                section.remove(&"block_states".into());
            }
        }
        record
    };
    let names = |chunks: [Chunk; 2]| chunks.map(|chunk| biome_names(&chunk, biomes));

    let [center, east] = names(generated_with_east(&record(true, false), &resources, true));
    assert!(center.contains(&"minecraft:mushroom_fields".into()));
    assert!(east.contains(&"minecraft:mushroom_fields".into()));
    let readable = names(generated_with_east(&record(true, true), &resources, true));
    assert!(center == readable[0], "the chunk itself");
    assert!(east == readable[1], "the new land beside it");

    let empty = record(false, false);
    let [center, _] = names(generated_with_east(&empty, &resources, true));
    let [fresh, _] = names(generated_with_east(&empty, &resources, false));
    assert!(center == fresh, "a chunk without blocks");
}

/// New land generated after the old chunk beside it finished reads the biomes it was saved with,
/// in the session that upgraded it as in the next one.
#[test]
#[ignore = "daily"]
fn new_land_reads_the_biomes_of_a_chunk_upgraded_this_session() {
    let resources = resources();
    let (registry, biomes) = (&resources.assets.registry, &resources.biomes);
    let mut record = old_record(registry, biomes, crate::chunk::LevelShape::OVERWORLD);
    use_mushroom_fields(&mut record);
    let world = |record: &NamedTag| {
        let (folder, save, generator) = saved_world(record, &resources);
        let old = crate::old_world::SavedOldWorld::new(
            save.clone(),
            resources.assets.clone(),
            resources.biomes.clone(),
            generator.inner.generator_data().clone(),
        );
        generator.inner.set_old_world(Arc::new(old));
        (folder, save, generator)
    };
    // Above the blended height: below it vanilla too gives other biomes in the next session
    // (`BlendingData.getBiomeColumn` reads a finished chunk's differently).
    let east = |generator: &Persistent<VanillaTerrain>| {
        let chunk = generator.finish(generator.proto(&mut generator.worker(), 1, 0));
        biome_names(&chunk, biomes).split_off((64 + 264) * 256)
    };
    let (_folder, save, generator) = world(&record);
    let mut worker = generator.worker();
    let mut around: [Proto; 9] =
        std::array::from_fn(|i| generator.proto(&mut worker, i as i32 % 3 - 1, i as i32 / 3 - 1));
    generator.decorate(&mut worker, &mut around);
    let [_, _, _, _, center, ..] = around;
    generator.save_finished(generator.finish(center));
    // As after playing on: the generator no longer has the biomes of the upgrade at hand.
    generator.inner.generator.forget_samples_of(&|_, _| true);
    let same_session = east(&generator);

    let saved = save.raw_chunk(0, 0).expect("saved");
    let (_folder, _, next) = world(&saved);
    let next_session = east(&next);
    assert!(next_session.contains(&"minecraft:mushroom_fields".into()));
    assert!(same_session == next_session);
}

/// `MineShaftCorridor.hasPlacedSpider` is saved once decoration places the spawner, so that the
/// next chunk the corridor reaches places no second one.
#[test]
#[ignore = "daily"]
fn a_resumed_old_chunk_saves_what_its_structure_pieces_placed() {
    let resources = resources();
    let read = |input: &str| horizon_core::nbt::parse_snbt(input).unwrap().0;
    let mut record = old_record(
        &resources.assets.registry,
        &resources.biomes,
        crate::chunk::LevelShape::OVERWORLD,
    );
    let Tag::Compound(root) = &mut record.tag else {
        panic!("a compound");
    };
    // At its target before its decoration: no retrogen is left.
    root.remove(&"retrogen".into());
    root.insert("status".into(), Tag::String("minecraft:terrain".into()));
    root.insert(
        "structures".into(),
        read(
            r#"{References:{},starts:{"minecraft:mineshaft":{id:"minecraft:mineshaft",ChunkX:0,ChunkZ:0,references:2,Children:[{id:"minecraft:mscorridor",BB:[I;4,20,1,6,22,10],O:0,GD:1,MST:0,hr:0b,sc:1b,hps:0b,Num:2}]}}}"#,
        ),
    );
    let (_folder, save, generator) = saved_world(&record, &resources);
    let mut worker = generator.worker();
    let mut around: [Proto; 9] =
        std::array::from_fn(|i| generator.proto(&mut worker, i as i32 % 3 - 1, i as i32 / 3 - 1));
    generator.decorate(&mut worker, &mut around);
    let [_, _, _, _, center, ..] = around;
    generator.save_finished(generator.finish(center));

    let saved = save.raw_chunk(0, 0).expect("record").tag;
    let Some(Tag::List(block_entities)) = saved.get("block_entities") else {
        panic!("block entities");
    };
    let spawner = Some(&Tag::String("minecraft:mob_spawner".into()));
    assert!(block_entities.iter().any(|b| b.get("id") == spawner));
    let start = (saved.get("structures"))
        .and_then(|s| s.get("starts"))
        .and_then(|s| s.get("minecraft:mineshaft"))
        .expect("the start");
    assert_eq!(start.get("references"), Some(&Tag::Int(2)));
    let Some(Tag::List(pieces)) = start.get("Children") else {
        panic!("pieces");
    };
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0].get("hps"), Some(&Tag::Byte(1)));
}

#[test]
#[ignore = "daily"]
fn an_upgrading_chunks_items_are_decoded_when_it_finishes() {
    let resources = resources();
    let read = |input: &str| horizon_core::nbt::parse_snbt(input).unwrap().0;
    // A spawn egg as a 1.10 world's upgrade leaves it: no registry holds "Bat".
    let old = r#"{Slot:0b,id:"minecraft:bat_spawn_egg",count:3,components:{"minecraft:entity_data":{id:"Bat"}}}"#;
    let decoded = r#"{Slot:0b,id:"minecraft:bat_spawn_egg",count:3}"#;
    // A packed one is not decoded until its chunk runs.
    for (packed, expected) in [(0, decoded), (1, old)] {
        let mut record = old_record(
            &resources.assets.registry,
            &resources.biomes,
            crate::chunk::LevelShape::OVERWORLD,
        );
        let Tag::Compound(root) = &mut record.tag else {
            panic!("a compound");
        };
        root.insert(
            "block_entities".into(),
            Tag::List(vec![read(&format!(
                r#"{{id:"minecraft:chest",x:3,y:40,z:3,keepPacked:{packed}b,Items:[{old}]}}"#
            ))]),
        );
        let (_folder, save, generator) = saved_world(&record, &resources);
        let tables = save.tables.get().expect("tables");
        tables.install_saved_item_registry(Arc::default());
        let chunk = generator.finish(generator.proto(&mut generator.worker(), 0, 0));
        generator.save_finished(chunk);
        let saved = save.read_record("region", 0, 0).expect("record").tag;
        let Some(Tag::List(chests)) = saved.get("block_entities") else {
            panic!("block entities");
        };
        assert_eq!(
            chests[0].get("Items"),
            Some(&Tag::List(vec![read(expected)])),
            "packed: {packed}"
        );
    }
}

/// Every name in a record: compound keys and strings.
fn collect_strings(tag: &Tag, into: &mut std::collections::BTreeSet<String>) {
    match tag {
        Tag::Compound(map) => {
            for (key, value) in map {
                into.insert(key.to_string_lossy());
                collect_strings(value, into);
            }
        }
        Tag::List(list) => list.iter().for_each(|v| collect_strings(v, into)),
        Tag::String(s) => {
            into.insert(s.to_string_lossy());
        }
        _ => {}
    }
}
