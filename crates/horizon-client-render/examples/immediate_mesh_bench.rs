//! Synchronous (immediate) section meshing for individual block edits
//! (`Streaming::mesh_immediate`, vanilla's `rebuildSectionSync` path): a fixed-seed
//! sequence of player-scoped block edits — interior edits and section-corner edits
//! that spill onto up to eight sections — each followed by one immediate remesh of
//! the affected sections, exactly as a placed/broken block is handled per frame.
//!
//!     cargo run --release -p horizon-client-render --example immediate_mesh_bench -- \
//!         <resources> [--small] [--json] [--repeats N] [--seed S]
//!
//! `<resources>` is a prepared vanilla root (or `$HORIZON_TEST_RESOURCES`); it
//! supplies the block registry and mesh/light tables only — the terrain is
//! generated here, deterministically, and lit before insertion, so each edit
//! takes the inline-relight path (`World::set` records a `light_edits` entry
//! only for a lit chunk).
//! Each repeat replays the same edit sequence on a fresh world; the mesh output
//! is hashed (key-sorted, so upload order cannot change it) and every repeat
//! must produce the same hash. Times are the median over repeats, split into the
//! edit phase (block write + immediate-section marking) and the mesh phase
//! (`mesh_immediate`, including its inline relight).
use horizon_client_render::{
    assets::Assets,
    biome::Biomes,
    chunk::Chunk,
    light::{LightTables, apply_lighting, light_chunk},
    mesher::{MeshTables, TerrainVertex},
    models,
    streaming::{ChunkGenerator, Proto, Streaming, WorkerContext},
    world::World,
};
use horizon_items::blocks::BlockFacts;
use horizon_world::registry::BlockStateId;
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

type Error = Box<dyn std::error::Error>;

/// The generator is never asked for a column (every column is inserted here);
/// it only satisfies `Streaming::new`'s worker pool.
struct Dummy;
impl ChunkGenerator for Dummy {
    type Worker = ();
    fn worker(&self) {}
    fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
        Box::new(Chunk::empty(x, z))
    }
    fn finish(&self, proto: Proto) -> Chunk {
        *proto.downcast::<Chunk>().unwrap()
    }
}

/// Fixed-seed xorshift, the same edit sequence on every run and every build.
struct Noise(u64);
impl Noise {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn flag<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> T {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Terrain height for global column `(x, z)`: a gentle fixed ramp, so sections
/// hold a mix of buried, surface and air cells.
fn surface(x: i32, z: i32) -> i32 {
    62 + ((x * 7 + z * 13).rem_euclid(5))
}

fn hash_meshes(
    meshes: &[((i32, i32, i32), horizon_client_render::mesher::SectionMesh)],
    hasher: &mut DefaultHasher,
) {
    let mut sorted: Vec<_> = meshes.iter().collect();
    sorted.sort_by_key(|(key, _)| *key);
    for (key, mesh) in sorted {
        key.hash(hasher);
        bytemuck::cast_slice::<TerrainVertex, u8>(&mesh.solid).hash(hasher);
        bytemuck::cast_slice::<TerrainVertex, u8>(&mesh.translucent).hash(hasher);
        bytemuck::cast_slice::<_, u8>(&mesh.packed).hash(hasher);
        mesh.visibility.hash(hasher);
        mesh.sprite_layers.hash(hasher);
        (mesh.block_entities.len(), mesh.lights.len()).hash(hasher);
    }
}

fn median(mut values: Vec<Duration>) -> Duration {
    if values.is_empty() {
        return Duration::ZERO;
    }
    values.sort_unstable();
    values[values.len() / 2]
}

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().collect();
    let root = args
        .get(1)
        .filter(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HORIZON_TEST_RESOURCES").map(PathBuf::from))
        .ok_or(
            "usage: immediate_mesh_bench <resources> [--small] [--json] [--repeats N] [--seed S]",
        )?;
    let small = args.iter().any(|a| a == "--small");
    let json = args.iter().any(|a| a == "--json");
    let seed: u64 = flag(&args, "--seed", 0x1234_5678_9abc_def0);
    let repeats: usize = flag(&args, "--repeats", if small { 3 } else { 5 });
    let edits: usize = flag(&args, "--edits", if small { 400 } else { 4_000 });

    let assets = Arc::new(Assets::load(&root)?);
    let render = Arc::new(assets.reload(
        &horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
    )?);
    let facts = BlockFacts::load(&root, &assets.registry)?;
    let visibility = models::load_visibility(&root, &assets.registry)?;
    let context = Arc::new(WorkerContext {
        tables: Arc::new(MeshTables::new(&assets, &render, &facts, visibility, None)?),
        light: Arc::new(LightTables::load(&root, &assets.registry, &facts)?),
        biomes: Arc::new(Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        )?),
        assets: assets.clone(),
        render,
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
    });
    let air = assets
        .registry
        .tolerant_state_id("minecraft:air", &[])
        .unwrap_or(BlockStateId(0));
    let stone = assets
        .registry
        .tolerant_state_id("minecraft:stone", &[])
        .ok_or("minecraft:stone not in registry")?;

    // The fixed edit sequence, planned once: positions (with section-corner and
    // section-face bias, so neighbour spill is exercised) only; the block placed
    // is whatever toggles the current cell, decided against the live world.
    let mut planned: Vec<(i32, i32, i32)> = Vec::with_capacity(edits);
    {
        let mut noise = Noise(seed);
        for _ in 0..edits {
            // Edit blocks live in columns -1..=0 either way: x,z in -16..=15.
            let gx = noise.below(32) as i32 - 16;
            let gz = noise.below(32) as i32 - 16;
            let corner = noise.below(2) == 0;
            let (x, z) = if corner {
                // Snap to a section corner (local 0 or 15) on both axes.
                let snap = |noise: &mut Noise, g: i32| {
                    let base = g & !15;
                    if noise.below(2) == 0 { base } else { base + 15 }
                };
                (snap(&mut noise, gx), snap(&mut noise, gz))
            } else {
                (gx, gz)
            };
            let face = noise.below(3) == 0;
            let y = if face {
                // On a section face: local y 0 or 15 of some section near the surface.
                let base = (surface(x, z) - 16) & !15;
                base + if noise.below(2) == 0 { 0 } else { 15 }
            } else {
                surface(x, z) - 4 + noise.below(10) as i32
            };
            planned.push((x, y, z));
        }
    }

    let run = |context: &Arc<WorkerContext>| -> Result<(u64, usize, Duration, Duration), Error> {
        let mut streaming = Streaming::new(Arc::new(Dummy), context.clone(), 1);
        streaming.center = (0, 0);
        streaming.radius = 3;
        streaming.remote = true;
        streaming.mesh = true;
        let mut world = World::new(air, 0);
        // 6x6 columns of deterministic terrain. Edits live in columns -1..=0;
        // a corner edit there marks sections in columns -2..=1, and a column
        // is only ready to mesh when all nine of its neighbours are lit, so
        // the halo must reach -3..=2 for every affected column to be ready.
        let mut chunks: Vec<Chunk> = Vec::with_capacity(36);
        for cz in -3..=2 {
            for cx in -3..=2 {
                let mut chunk = Chunk::empty(cx, cz);
                for lz in 0..16 {
                    for lx in 0..16 {
                        let (gx, gz) = (cx * 16 + lx, cz * 16 + lz);
                        for y in -64..surface(gx, gz) {
                            chunk.set(lx, y, lz, stone.0);
                        }
                    }
                }
                chunks.push(chunk);
            }
        }
        // Light the terrain before insertion (as a server's columns arrive
        // lit): `insert_remote` marks `Streaming::lit`, but only a chunk
        // whose own `lit` is set makes `World::set` record a `light_edits`
        // entry — otherwise `mesh_immediate` never enters its inline
        // relighting and the timings omit the relight workload.
        for i in 0..chunks.len() {
            let (cx, cz) = (chunks[i].x, chunks[i].z);
            let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                std::array::from_fn(|dx| {
                    chunks
                        .iter()
                        .find(|c| c.x == cx + dx as i32 - 1 && c.z == cz + dz as i32 - 1)
                })
            });
            let lights = light_chunk(&region, &context.light, streaming.sky_light);
            apply_lighting(&mut chunks[i], lights);
            chunks[i].lit = true;
        }
        for chunk in chunks {
            streaming.insert_remote(&mut world, chunk);
        }
        world.dirty_sections.clear();

        let mut hasher = DefaultHasher::new();
        let mut sections = 0usize;
        let mut edit_time = Duration::ZERO;
        let mut mesh_time = Duration::ZERO;
        for &(x, y, z) in &planned {
            let current = world
                .chunks
                .get(&(x >> 4, z >> 4))
                .map(|c| c.get(x & 15, y, z & 15))
                .unwrap_or(0);
            let next = if current == stone.0 { air } else { stone };
            let started = Instant::now();
            world.begin_player_edit();
            world.set(x, y, z, next)?;
            world.end_player_edit();
            edit_time += started.elapsed();
            let started = Instant::now();
            // Mode 1 (Semi-Blocking): player edits only, no nearby budget, so
            // the meshed set — and the hash — is fully deterministic.
            let meshes = streaming.mesh_immediate(&mut world, 1, &[]);
            mesh_time += started.elapsed();
            sections += meshes.len();
            hash_meshes(&meshes, &mut hasher);
            streaming.free(meshes);
        }
        Ok((hasher.finish(), sections, edit_time, mesh_time))
    };

    let mut hashes = Vec::new();
    let mut edit_times = Vec::new();
    let mut mesh_times = Vec::new();
    let mut sections = 0usize;
    for _ in 0..repeats.max(1) {
        let (hash, n, edit, mesh) = run(&context)?;
        assert!(
            n > 0,
            "no sections meshed: edits did not reach mesh_immediate"
        );
        hashes.push(hash);
        sections = n;
        edit_times.push(edit);
        mesh_times.push(mesh);
    }
    assert!(
        hashes.iter().all(|&h| h == hashes[0]),
        "mesh hash differs across repeats: {hashes:016x?}"
    );
    let edit_ms = median(edit_times).as_secs_f64() * 1e3;
    let mesh_ms = median(mesh_times).as_secs_f64() * 1e3;
    if json {
        println!(
            "{{\"edits\":{},\"sections\":{},\"hash\":\"{:016x}\",\"edit_ms\":{:.3},\"mesh_ms\":{:.3},\"repeats\":{}}}",
            planned.len(),
            sections,
            hashes[0],
            edit_ms,
            mesh_ms,
            repeats.max(1)
        );
    } else {
        println!(
            "{} edits -> {} sections remeshed (hash {:016x}): edit phase {:.3} ms, mesh phase {:.3} ms (medians of {})",
            planned.len(),
            sections,
            hashes[0],
            edit_ms,
            mesh_ms,
            repeats.max(1)
        );
    }
    Ok(())
}
