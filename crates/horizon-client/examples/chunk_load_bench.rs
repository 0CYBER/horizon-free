//! What a column costs to load, on real terrain: generates and lights the
//! columns around a point with the vanilla generator, as a world being explored
//! does, then meshes every section of the inner columns on this one thread, so a
//! change to generation or meshing shows as time per column and per section.
//!
//!     cargo run --release -p horizon-client-lib --example chunk_load_bench -- \
//!         .local/horizon-client/26.4.1 [--seed 1234] [--center CX CZ] [--radius 8]
//!         [--threads N] [--rounds 3] [--mesh-threads N]
//!         [--leaf-culling off|hidden|solid|solid-aggressive|hollow] [--json out.json]
//!
//! The default centre is the village of `tools/perf_bench.py`. The generation
//! figure is wall time with N workers (the game's own pool); the mesh figure is
//! this thread's CPU time in the workers' path (`Mesher::mesh_reusing` with a
//! recycled mesh and scratch, then `sort_solid`), each section's best of
//! `--rounds`, so other work on the machine changes it less; then the wall time
//! of `--mesh-threads` threads meshing them all at once. The checksum of the
//! meshes (vertices and visibility) shows that an A/B pair of builds made the
//! same ones.
extern crate horizon_client_lib as horizon_client;
#[path = "../src/test_resources.rs"]
mod test_resources;
use horizon_client::{
    assets::Assets,
    biome::Biomes,
    blocks::BlockFacts,
    chunk::{HEIGHT, block_strategy, known_block_state, known_blocks_only},
    graphics::LeafCullingMode,
    light::LightTables,
    mesher::{MeshScratch, MeshTables, Mesher, Region, SectionMesh, TerrainVertex, borrow},
    models,
    spans::thread_cpu,
    streaming::{Streaming, WorkerContext},
    vanillagen::VanillaTerrain,
    world::World,
};
use horizon_core::biome::{BiomeZoom, obfuscate_seed};
use horizon_core::paletted::{PalettedContainer, Strategy, storage_len};
use horizon_world::native_load_context::DataLoadOrigin;
use horizon_world::registry::BlockStateId;
use std::{
    collections::HashSet,
    hash::{DefaultHasher, Hash, Hasher},
    hint::black_box,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

type Error = Box<dyn std::error::Error>;

fn flag<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> T {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1)?.parse().ok())
        .unwrap_or(default)
}

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().collect();
    let root = PathBuf::from(args.get(1).ok_or("usage: chunk_load_bench <resources>")?);
    let seed: i64 = flag(&args, "--seed", 1234);
    let radius: i32 = flag(&args, "--radius", 8);
    let rounds: usize = flag(&args, "--rounds", 3);
    let threads: usize = flag(
        &args,
        "--threads",
        thread::available_parallelism().map_or(2, |n| n.get()),
    );
    let leaf_culling = match args.iter().position(|a| a == "--leaf-culling") {
        Some(i) => {
            let value = args
                .get(i + 1)
                .ok_or("--leaf-culling expects off|hidden|solid|solid-aggressive|hollow")?;
            match value.as_str() {
                "off" => LeafCullingMode::Off,
                "hidden" => LeafCullingMode::Hidden,
                "solid" => LeafCullingMode::Solid,
                "solid-aggressive" | "solid_aggressive" => LeafCullingMode::SolidAggressive,
                "hollow" => LeafCullingMode::Hollow,
                other => {
                    return Err(format!(
                        "unknown --leaf-culling mode '{other}' (expected off|hidden|solid|solid-aggressive|hollow)"
                    )
                    .into());
                }
            }
        }
        None => LeafCullingMode::Off,
    };
    let center = args
        .iter()
        .position(|a| a == "--center")
        .map(|i| -> Result<(i32, i32), Error> {
            Ok((
                args.get(i + 1).ok_or("--center CX CZ")?.parse()?,
                args.get(i + 2).ok_or("--center CX CZ")?.parse()?,
            ))
        })
        .transpose()?
        .unwrap_or((-60, 10));

    let assets = Arc::new(Assets::load(&root)?);
    let render = Arc::new(assets.reload(
        &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
    )?);
    let facts = BlockFacts::load(&root, &assets.registry)?;
    let visibility = models::load_visibility(&root, &assets.registry)?;
    let biomes = Arc::new(Biomes::load(
        &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
    )?);
    let context = Arc::new(WorkerContext {
        tables: Arc::new(MeshTables::new(&assets, &render, &facts, visibility, None)?),
        light: Arc::new(LightTables::load(&root, &assets.registry, &facts)?),
        biomes: biomes.clone(),
        assets: assets.clone(),
        render,
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
    });
    let item_data = test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad)?;
    let terrain = VanillaTerrain::new(
        horizon_client::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: &assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        },
        seed,
    )?;

    // Generation and light, on the game's worker pool (`threads` workers).
    // Meshing is left out here and measured on its own below.
    horizon_threads::jobs::configure(threads);
    let mut streaming = Streaming::new(Arc::new(terrain), context.clone(), threads);
    streaming.mesh = false;
    streaming.center = center;
    streaming.radius = radius;
    let mut world = World::new(BlockStateId(0), 0);
    let started = Instant::now();
    let mut quiet = 0;
    while quiet < 100 {
        let before = world.chunks.len();
        let _ = streaming.update(&mut world);
        thread::sleep(Duration::from_millis(2));
        quiet = if streaming.pending() == 0 && before == world.chunks.len() {
            quiet + 1
        } else {
            0
        };
    }
    let generated = started.elapsed() - Duration::from_millis(2 * 100);
    let columns = world.chunks.len();
    println!(
        "generated and lit {columns} columns in {:.0} ms with {threads} workers ({:.2} ms per column)",
        generated.as_secs_f64() * 1e3,
        generated.as_secs_f64() * 1e3 / columns.max(1) as f64
    );

    // Meshing every section of the columns whose neighbours are all loaded.
    let inner = radius - 1;
    let regions: Vec<(Region, i32)> = (center.0 - inner..=center.0 + inner)
        .flat_map(|x| (center.1 - inner..=center.1 + inner).map(move |z| (x, z)))
        .filter_map(|(x, z)| {
            let region: Region = std::array::from_fn(|dz| {
                std::array::from_fn(|dx| {
                    world
                        .chunks
                        .get(&(x + dx as i32 - 1, z + dz as i32 - 1))
                        .cloned()
                })
            });
            region
                .iter()
                .flatten()
                .all(Option::is_some)
                .then_some(region)
        })
        .flat_map(|region| (0..HEIGHT / 16).map(move |sy| (region.clone(), sy)))
        .collect();
    let one = mesh_rounds(&context, seed, &regions, rounds, leaf_culling)?;
    let mut sorted = one.per_section.clone();
    sorted.sort_unstable();
    let pct = |p: f64| {
        let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
        sorted.get(i).map_or(0.0, |d| d.as_secs_f64() * 1e6)
    };
    let total: Duration = one.per_section.iter().sum();
    let filled: Vec<Duration> = one
        .per_section
        .iter()
        .zip(&one.vertices_per_section)
        .filter(|&(_, &v)| v > 0)
        .map(|(d, _)| *d)
        .collect();
    let filled_total: Duration = filled.iter().sum();
    let bytes = one.vertices * std::mem::size_of::<TerrainVertex>();
    println!(
        "meshed {} sections ({} with geometry, {} vertices, {:.1} MB of vertices, checksum {:016x}) in {:.1} ms of CPU ({:.1} us per section)",
        regions.len(),
        filled.len(),
        one.vertices,
        bytes as f64 / 1e6,
        one.checksum,
        total.as_secs_f64() * 1e3,
        total.as_secs_f64() * 1e6 / regions.len().max(1) as f64
    );
    println!(
        "per section (best of {rounds} rounds, us): p50 {:.1} p90 {:.1} p99 {:.1} max {:.1}; with geometry: mean {:.1}; {:.0} sections/s per core",
        pct(0.5),
        pct(0.9),
        pct(0.99),
        pct(1.0),
        filled_total.as_secs_f64() * 1e6 / filled.len().max(1) as f64,
        regions.len() as f64 / total.as_secs_f64().max(1e-9),
    );
    // Every worker meshing at once: the throughput a world being explored gets,
    // memory bandwidth and the allocator included.
    let mesh_threads: usize = flag(&args, "--mesh-threads", threads);
    let parallel = mesh_parallel(&context, seed, &regions, mesh_threads, leaf_culling)?;
    println!(
        "{mesh_threads} threads meshed {} sections in {:.1} ms of wall time: {:.0} sections/s",
        regions.len(),
        parallel.as_secs_f64() * 1e3,
        regions.len() as f64 / parallel.as_secs_f64().max(1e-9)
    );
    if let Some(path) = args
        .iter()
        .position(|a| a == "--json")
        .and_then(|i| args.get(i + 1))
    {
        let json = format!(
            concat!(
                "{{\"sections\":{},\"filled\":{},\"vertices\":{},\"vertex_bytes\":{},",
                "\"checksum\":\"{:016x}\",\"cpu_ms\":{:.3},\"p50_us\":{:.2},\"p90_us\":{:.2},",
                "\"p99_us\":{:.2},\"max_us\":{:.2},\"filled_mean_us\":{:.2},",
                "\"mesh_threads\":{},\"parallel_per_s\":{:.1}}}\n"
            ),
            regions.len(),
            filled.len(),
            one.vertices,
            bytes,
            one.checksum,
            total.as_secs_f64() * 1e3,
            pct(0.5),
            pct(0.9),
            pct(0.99),
            pct(1.0),
            filled_total.as_secs_f64() * 1e6 / filled.len().max(1) as f64,
            mesh_threads,
            regions.len() as f64 / parallel.as_secs_f64().max(1e-9),
        );
        std::fs::write(path, json)?;
    }
    // Client chunk decode (`remote_chunks::decode_block_container`'s path:
    // `PalettedContainer::from_wire` + `known_blocks_only` + the uniform
    // collapse) over the generated sections, in the wire shapes a server
    // sends. This is opt-in so the meshing figures above are unchanged.
    let decode_rounds: usize = flag(&args, "--decode-rounds", 0);
    if decode_rounds > 0 {
        decode_phase(&world, center, inner, assets.registry.len(), decode_rounds)?;
    }
    Ok(())
}

/// One section as it arrives on the wire, plus the values it must decode to
/// (out-of-registry ids read as air, as `known_blocks_only` does).
struct WireSection {
    bits: u8,
    palette: Vec<u32>,
    be: Vec<u8>,
    expected: Box<[u32; 4096]>,
}

fn pack_be(values: &[u32; 4096], bits: u8) -> Vec<u8> {
    let per = 64 / usize::from(bits);
    let mut words = vec![0u64; storage_len(bits, 4096)];
    for (i, &v) in values.iter().enumerate() {
        words[i / per] |= u64::from(v) << ((i % per) * usize::from(bits));
    }
    let mut be = Vec::with_capacity(words.len() * 8);
    for w in &words {
        be.extend_from_slice(&w.to_be_bytes());
    }
    be
}

fn decode_wire(wire: &WireSection, ours: Strategy) -> PalettedContainer {
    if wire.bits == 0 {
        let raw = wire.palette[0];
        let v = if known_block_state(raw) && u64::from(raw) >> ours.global_bits == 0 {
            raw
        } else {
            0
        };
        return PalettedContainer::new(ours, v);
    }
    let words: Vec<u64> = wire
        .be
        .as_chunks::<8>()
        .0
        .iter()
        .map(|b| u64::from_be_bytes(*b))
        .collect();
    let strategy = if ours.wire_has_palette(wire.bits) {
        ours
    } else {
        Strategy::blocks(wire.bits)
    };
    let mut blocks = known_blocks_only(
        PalettedContainer::from_wire(strategy, wire.bits, wire.palette.clone(), words)
            .expect("wire section"),
    );
    if blocks.bits() != 0
        && let Some(v) = blocks.uniform()
    {
        blocks = PalettedContainer::new(ours, v);
    }
    blocks
}

fn decode_phase(
    world: &World,
    center: (i32, i32),
    inner: i32,
    registry_len: usize,
    rounds: usize,
) -> Result<(), Error> {
    let ours = block_strategy();
    let max_valid = u64::try_from(registry_len)
        .unwrap_or(u64::MAX)
        .min(1u64 << ours.global_bits.min(32));
    let expected_of = |values: &[u32; 4096]| -> Box<[u32; 4096]> {
        Box::new(std::array::from_fn(|i| {
            let v = values[i];
            if u64::from(v) >= max_valid { 0 } else { v }
        }))
    };
    let mut seen: HashSet<usize> = HashSet::new();
    let mut shapes: Vec<(&str, Vec<WireSection>)> = vec![
        ("asis", Vec::new()),
        ("global16", Vec::new()),
        ("global15", Vec::new()),
    ];
    let mut section_index = 0usize;
    for x in center.0 - inner..=center.0 + inner {
        for z in center.1 - inner..=center.1 + inner {
            let Some(chunk) = world.chunks.get(&(x, z)) else {
                continue;
            };
            for section in &chunk.sections {
                if !seen.insert(std::sync::Arc::as_ptr(section) as usize) {
                    continue;
                }
                let mut values = [0u32; 4096];
                section.blocks.unpack(&mut values);
                let expected = expected_of(&values);
                let (bits, palette, words) = section.blocks.to_wire();
                let mut be = Vec::with_capacity(words.len() * 8);
                for w in words.iter() {
                    be.extend_from_slice(&w.to_be_bytes());
                }
                shapes[0].1.push(WireSection {
                    bits,
                    palette,
                    be,
                    expected: expected.clone(),
                });
                // Every third section carries ids past our registry, so the
                // unknown-id path is part of the oracle, not just timing.
                let mut injected = values;
                if section_index.is_multiple_of(3) {
                    for v in injected.iter_mut().skip(997).step_by(997) {
                        *v = u32::try_from(registry_len).unwrap_or(u32::MAX) + 5;
                    }
                }
                let injected_expected = expected_of(&injected);
                if (registry_len as u64) + 5 < (1u64 << 16) {
                    shapes[1].1.push(WireSection {
                        bits: 16,
                        palette: Vec::new(),
                        be: pack_be(&injected, 16),
                        expected: injected_expected.clone(),
                    });
                }
                if (registry_len as u64) + 5 < (1u64 << 15) {
                    shapes[2].1.push(WireSection {
                        bits: 15,
                        palette: Vec::new(),
                        be: pack_be(&injected, 15),
                        expected: injected_expected,
                    });
                }
                section_index += 1;
            }
        }
    }
    for (name, wires) in &shapes {
        if wires.is_empty() {
            continue;
        }
        // Oracle round (untimed): every wire shape decodes to its values.
        let mut hash = DefaultHasher::new();
        for wire in wires {
            let decoded = decode_wire(wire, ours);
            let mut got = [0u32; 4096];
            decoded.unpack(&mut got);
            assert_eq!(&got, &*wire.expected, "decode shape {name}");
            decoded.bits().hash(&mut hash);
            got.hash(&mut hash);
        }
        let checksum = hash.finish();
        let started = thread_cpu().ok_or("no thread CPU clock here")?;
        for _ in 0..rounds {
            for wire in wires {
                black_box(decode_wire(wire, ours));
            }
        }
        let spent = thread_cpu().ok_or("no thread CPU clock here")? - started;
        let per_us = spent.as_secs_f64() * 1e6 / (wires.len() * rounds) as f64;
        println!(
            "decoded {} {} sections x{rounds} in {:.1} ms of CPU ({per_us:.2} us per section, checksum {checksum:016x})",
            wires.len(),
            name,
            spent.as_secs_f64() * 1e3
        );
        println!(
            "{}",
            serde_json::json!({"phase":"decode","shape":name,"sections":wires.len(),"rounds":rounds,"cpu_us_per_section":per_us,"checksum":format!("{checksum:016x}")})
        );
    }
    Ok(())
}

fn mesher<'a>(context: &'a WorkerContext, seed: i64, leaf_culling: LeafCullingMode) -> Mesher<'a> {
    Mesher {
        nether_shading: false,
        shader_pack_lighting: false,
        separate_ao: false,
        shader_pack: false,
        looks: false,
        zoom: BiomeZoom::new(obfuscate_seed(seed)),
        blend_radius: 2,
        smooth_lighting: true,
        cutout_leaves: true,
        opaque_ice: false,
        translucent_layers: &[],
        leaf_culling,
        hidden_states: &[],
        part_tables: Default::default(),
        model_data: &[],
        assets: &context.assets,
        render: &context.render,
        tables: &context.tables,
        biomes: &context.biomes,
        visibility: context.tables.visibility.clone(),
    }
}

struct Rounds {
    /// Each section's CPU time, the least of the rounds.
    per_section: Vec<Duration>,
    vertices_per_section: Vec<usize>,
    vertices: usize,
    checksum: u64,
}

/// Meshes every section `rounds` times on this thread the way a worker does:
/// one mesher (its face cache kept), one scratch, the mesh buffers recycled,
/// and the solid quads sorted by side.
fn mesh_rounds(
    context: &WorkerContext,
    seed: i64,
    regions: &[(Region, i32)],
    rounds: usize,
    leaf_culling: LeafCullingMode,
) -> Result<Rounds, Error> {
    let mut mesher = mesher(context, seed, leaf_culling);
    let mut scratch = MeshScratch::default();
    let mut recycled = SectionMesh::default();
    let mut per_section = vec![Duration::MAX; regions.len()];
    let mut vertices_per_section = vec![0; regions.len()];
    let mut checksum = 0;
    for _ in 0..rounds.max(1) {
        let mut hash = DefaultHasher::new();
        for (i, (region, sy)) in regions.iter().enumerate() {
            let started = thread_cpu().ok_or("no thread CPU clock here")?;
            let mut mesh = mesher.mesh_reusing(&borrow(region), *sy, recycled, &mut scratch);
            mesh.sort_solid();
            let spent = thread_cpu().ok_or("no thread CPU clock here")? - started;
            per_section[i] = per_section[i].min(spent);
            vertices_per_section[i] = mesh.solid.len() + mesh.translucent.len();
            bytemuck::cast_slice::<_, u8>(&mesh.solid).hash(&mut hash);
            bytemuck::cast_slice::<_, u8>(&mesh.translucent).hash(&mut hash);
            mesh.visibility.hash(&mut hash);
            recycled = mesh;
        }
        checksum = hash.finish();
    }
    let vertices = vertices_per_section.iter().sum();
    Ok(Rounds {
        per_section,
        vertices_per_section,
        vertices,
        checksum,
    })
}

/// Wall time for `threads` workers to mesh every section once between them.
fn mesh_parallel(
    context: &WorkerContext,
    seed: i64,
    regions: &[(Region, i32)],
    threads: usize,
    leaf_culling: LeafCullingMode,
) -> Result<Duration, Error> {
    let next = AtomicUsize::new(0);
    let started = Instant::now();
    thread::scope(|scope| {
        for _ in 0..threads.max(1) {
            scope.spawn(|| {
                let mut mesher = mesher(context, seed, leaf_culling);
                let mut scratch = MeshScratch::default();
                let mut recycled = SectionMesh::default();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((region, sy)) = regions.get(i) else {
                        break;
                    };
                    let mut mesh =
                        mesher.mesh_reusing(&borrow(region), *sy, recycled, &mut scratch);
                    mesh.sort_solid();
                    recycled = mesh;
                }
            });
        }
    });
    Ok(started.elapsed())
}
