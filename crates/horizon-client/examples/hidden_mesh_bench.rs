//! How much of a view's meshing belongs to sections cave culling never draws.
//! The columns of a fixed seed are generated and lit, every section is meshed,
//! the visibility of each goes to the occlusion graph, and its search from a
//! camera at the surface and one in a cave says which sections are reached,
//! and what `gfx::deferred` leaves of the work.
//!
//!     cargo run --profile fast -p horizon-client-lib --example hidden_mesh_bench -- \
//!         .local/horizon-client/26.4.1 [--seed 1234] [--center CX CZ] [--radius 8,16,24]
//!
//! CPU only: it says nothing about GPU time or frame rate.
extern crate horizon_client_lib as horizon_client;
#[path = "../src/test_resources.rs"]
mod test_resources;
use glam::DVec3;
use horizon_client::{
    assets::Assets,
    biome::Biomes,
    blocks::BlockFacts,
    gfx::Occlusion,
    graphics::LeafCullingMode,
    light::LightTables,
    mesher::{self, MeshScratch, MeshTables, Mesher, TerrainVertex},
    models,
    streaming::{NEAR_CHUNKS, Streaming, WorkerContext, in_view_distance},
    vanillagen::VanillaTerrain,
    world::World,
};
use horizon_core::biome::BiomeZoom;
use horizon_world::native_load_context::DataLoadOrigin;
use horizon_world::registry::BlockStateId;
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

type Error = Box<dyn std::error::Error>;

fn flag<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> T {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1)?.parse().ok())
        .unwrap_or(default)
}

/// One meshed section.
struct Meshed {
    key: (i32, i32, i32),
    visibility_bits: u64,
    /// Column distance from the camera's, in rings of 8 chunks.
    ring: usize,
    quads: usize,
    bytes: usize,
    time: Duration,
    /// Computing its visibility alone.
    visibility: Duration,
    block_entities: bool,
}

#[derive(Default, Clone, Copy)]
struct Sum {
    jobs: usize,
    sections: usize,
    quads: usize,
    bytes: usize,
    time: Duration,
}

impl Sum {
    fn add(&mut self, m: &Meshed) {
        self.jobs += 1;
        self.sections += usize::from(m.quads > 0);
        self.quads += m.quads;
        self.bytes += m.bytes;
        self.time += m.time;
    }
}

fn percent(part: f64, all: f64) -> f64 {
    100.0 * part / all.max(1e-12)
}

fn report(label: &str, all: Sum, hidden: Sum) {
    println!(
        "  {label:>6} | {:6} {:5.1}% | {:6} {:5.1}% | {:9} {:5.1}% | {:8.1} MB {:5.1}% | {:8.0} ms {:5.1}%",
        all.jobs,
        percent(hidden.jobs as f64, all.jobs as f64),
        all.sections,
        percent(hidden.sections as f64, all.sections as f64),
        all.quads,
        percent(hidden.quads as f64, all.quads as f64),
        all.bytes as f64 / 1e6,
        percent(hidden.bytes as f64, all.bytes as f64),
        all.time.as_secs_f64() * 1e3,
        percent(hidden.time.as_secs_f64(), all.time.as_secs_f64()),
    );
}

/// The sections `gfx::deferred` meshes in full: near the camera, or reached,
/// or beside a reached one.
fn wanted(graph: &Occlusion, camera: (i32, i32), (x, y, z): (i32, i32, i32)) -> bool {
    (x - camera.0).pow(2) + (z - camera.1).pow(2) <= NEAR_CHUNKS.pow(2)
        || [
            (x, y, z),
            (x - 1, y, z),
            (x + 1, y, z),
            (x, y - 1, z),
            (x, y + 1, z),
            (x, y, z - 1),
            (x, y, z + 1),
        ]
        .into_iter()
        .any(|key| graph.contains(key))
}

/// A search that has every visibility set so far.
fn search(graph: &mut Occlusion, camera: DVec3, radius: i32) {
    let due = graph.search_with_edits();
    loop {
        graph.update(camera, radius + 2);
        if graph.reach().is_some() && graph.landed_search() >= due {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The work for a full view with deferral: settled, and as loaded nearest
/// column first with a search after every 64 columns, which over-builds where
/// the graph saw through columns not yet known.
fn with_deferral(
    graph: &Occlusion,
    camera: DVec3,
    center: (i32, i32),
    radius: i32,
    meshed: &[Meshed],
    min_y: i32,
    sections: i32,
) {
    let column = (
        (camera.x.floor() as i32) >> 4,
        (camera.z.floor() as i32) >> 4,
    );
    let mut view: Vec<&Meshed> = meshed
        .iter()
        .filter(|m| in_view_distance(center, radius, m.key.0, m.key.2))
        .collect();
    view.sort_by_key(|m| (m.key.0 - column.0).pow(2) + (m.key.2 - column.1).pow(2));
    let mut built = vec![false; view.len()];
    let start = Instant::now();
    for (b, m) in built.iter_mut().zip(&view) {
        *b = m.block_entities || wanted(graph, column, m.key);
    }
    let check = start.elapsed();

    let mut loading = Occlusion::new(min_y, sections);
    let mut loaded = vec![false; view.len()];
    let (mut at, mut columns) = (0, 0);
    let mut last = None;
    while at < view.len() {
        let mut end = at;
        while end < view.len() && columns < 64 {
            let m = view[end];
            let c = (m.key.0, m.key.2);
            if last.replace(c) != Some(c) {
                columns += 1;
            }
            loading.set(m.key, m.visibility_bits);
            end += 1;
        }
        columns = 0;
        at = end;
        search(&mut loading, camera, radius);
        for (b, m) in loaded[..end].iter_mut().zip(&view) {
            *b |= m.block_entities || wanted(&loading, column, m.key);
        }
    }

    let full: Duration = view.iter().map(|m| m.time).sum();
    let bytes: usize = view.iter().map(|m| m.bytes).sum();
    println!(
        "    without deferral: {} full mesh jobs, {:.0} ms mesher CPU, {:.1} MB",
        view.len(),
        full.as_secs_f64() * 1e3,
        bytes as f64 / 1e6,
    );
    for (name, built) in [("settled", &built), ("as loaded", &loaded)] {
        let (mut jobs, mut alone, mut time, mut kept) = (0, 0, Duration::ZERO, 0);
        for (&b, m) in built.iter().zip(&view) {
            let near =
                (m.key.0 - column.0).pow(2) + (m.key.2 - column.1).pow(2) <= NEAR_CHUNKS.pow(2);
            // A far section is first a visibility job, then meshed if woken.
            if !near && !m.block_entities {
                alone += 1;
                time += m.visibility;
            }
            if b {
                jobs += 1;
                time += m.time;
                kept += m.bytes;
            }
        }
        println!(
            "    with, {name}: {jobs} full mesh jobs + {alone} visibility jobs, {:.0} ms mesher CPU ({:.0}% less), {:.1} MB ({:.0}% less)",
            time.as_secs_f64() * 1e3,
            percent(
                (full.saturating_sub(time)).as_secs_f64(),
                full.as_secs_f64()
            ),
            kept as f64 / 1e6,
            percent((bytes - kept) as f64, bytes as f64),
        );
    }
    println!(
        "    reached check over all {} sections: {:.3} ms",
        view.len(),
        check.as_secs_f64() * 1e3
    );
}

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().collect();
    let root = PathBuf::from(args.get(1).ok_or("usage: hidden_mesh_bench <resources>")?);
    let seed: i64 = flag(&args, "--seed", 1234);
    let radii: Vec<i32> = flag(&args, "--radius", String::from("8,16,24"))
        .split(',')
        .map(str::parse)
        .collect::<Result<_, _>>()?;
    let center = args
        .iter()
        .position(|a| a == "--center")
        .and_then(|i| {
            Some((
                args.get(i + 1)?.parse().ok()?,
                args.get(i + 2)?.parse().ok()?,
            ))
        })
        .unwrap_or((-60, 10));
    let far = *radii.iter().max().ok_or("no radius")?;

    mesher::packed::pack_quads(true);
    let assets = Arc::new(Assets::load(&root)?);
    let resources = horizon_assets::resource_source::ResourceRoot::directory(root.clone());
    let render = Arc::new(assets.reload(&resources)?);
    let facts = BlockFacts::load(&root, &assets.registry)?;
    let visibility = models::load_visibility(&root, &assets.registry)?;
    let biomes = Arc::new(Biomes::load(&resources)?);
    let context = Arc::new(WorkerContext {
        tables: Arc::new(MeshTables::new(&assets, &render, &facts, visibility, None)?),
        light: Arc::new(LightTables::load(&root, &assets.registry, &facts)?),
        biomes: biomes.clone(),
        assets: assets.clone(),
        render: render.clone(),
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

    let started = Instant::now();
    let threads = std::thread::available_parallelism()?.get();
    let mut streaming = Streaming::new(Arc::new(terrain), context.clone(), threads);
    streaming.mesh = false;
    streaming.center = center;
    streaming.radius = far + 2;
    let mut world = World::new(BlockStateId(0), 0);
    let view: Vec<(i32, i32)> = (center.0 - far - 1..=center.0 + far + 1)
        .flat_map(|x| (center.1 - far - 1..=center.1 + far + 1).map(move |z| (x, z)))
        .filter(|&(x, z)| in_view_distance(center, far, x, z))
        .collect();
    let ready = |world: &World| {
        view.iter().all(|&(x, z)| {
            (-1..=1).all(|dx| {
                (-1..=1).all(|dz| world.chunks.get(&(x + dx, z + dz)).is_some_and(|c| c.lit))
            })
        })
    };
    loop {
        let _ = streaming.update(&mut world);
        if ready(&world) {
            break;
        }
        if started.elapsed() > Duration::from_secs(1500) {
            return Err("generation timed out".into());
        }
        streaming.wait(Duration::from_millis(2));
    }
    drop(streaming);
    println!(
        "seed {seed}, centre {center:?}, {} columns generated and lit in {:.0} s",
        view.len(),
        started.elapsed().as_secs_f64()
    );

    let (min_y, sections) = {
        let c = &world.chunks[&center];
        (c.min_y(), c.sections.len() as i32)
    };
    let tables = &context.tables;
    let mut mesher = Mesher {
        nether_shading: false,
        shader_pack_lighting: false,
        separate_ao: false,
        shader_pack: false,
        looks: false,
        assets: &assets,
        render: &render,
        tables,
        biomes: &biomes,
        visibility: tables.visibility.clone(),
        zoom: BiomeZoom::new(0),
        blend_radius: 2,
        smooth_lighting: true,
        cutout_leaves: true,
        opaque_ice: false,
        translucent_layers: &[],
        leaf_culling: LeafCullingMode::Off,
        hidden_states: &[],
        part_tables: Default::default(),
        model_data: &[],
    };
    let mut scratch = MeshScratch::default();
    let mut mesh = mesher::SectionMesh::default();
    let mut meshed = Vec::new();
    let mut visibilities = Vec::new();
    let mut visibility_time = Duration::ZERO;
    for &(x, z) in &view {
        let region: [[_; 3]; 3] = std::array::from_fn(|dz| {
            std::array::from_fn(|dx| {
                world
                    .chunks
                    .get(&(x + dx as i32 - 1, z + dz as i32 - 1))
                    .map(|c| &**c)
            })
        });
        let column = region[1][1].ok_or("missing column")?;
        let distance = f64::from((x - center.0).pow(2) + (z - center.1).pow(2)).sqrt();
        for sy in 0..sections {
            let section = &column.sections[sy as usize];
            if section.is_uniform(0) {
                continue;
            }
            let start = Instant::now();
            mesh = mesher.mesh_reusing(&region, sy, mesh, &mut scratch);
            mesh.sort_solid();
            let time = start.elapsed();
            let start = Instant::now();
            let alone = std::hint::black_box(tables.section_visibility(section, &[]));
            let alone_time = start.elapsed();
            visibility_time += alone_time;
            assert_eq!(
                alone, mesh.visibility,
                "visibility alone differs at {x} {sy} {z}"
            );
            let solid = if mesh.packed.is_empty() {
                std::mem::size_of_val(mesh.solid.as_slice())
            } else {
                std::mem::size_of_val(mesh.packed.as_slice())
            };
            let translucent = mesh.translucent.len() * std::mem::size_of::<TerrainVertex>();
            visibilities.push(((x, sy, z), mesh.visibility));
            meshed.push(Meshed {
                key: (x, sy, z),
                visibility_bits: mesh.visibility,
                ring: (distance / 8.0).ceil().max(1.0) as usize - 1,
                quads: (mesh.solid.len() + mesh.translucent.len()) / 4,
                bytes: solid + translucent,
                time,
                visibility: alone_time,
                block_entities: !mesh.block_entities.is_empty(),
            });
        }
    }

    // Cameras: an eye above the centre column's highest block, and the open
    // cell with a floor nearest the centre well below the surface.
    let top = |world: &World, x: i32, z: i32| {
        (min_y..min_y + sections * 16)
            .rev()
            .find(|&y| world.block(x, y, z) != world.air)
            .unwrap_or(min_y)
    };
    let (bx, bz) = (center.0 * 16 + 8, center.1 * 16 + 8);
    let surface = DVec3::new(
        f64::from(bx) + 0.5,
        f64::from(top(&world, bx, bz)) + 2.62,
        f64::from(bz) + 0.5,
    );
    let mut cave = None;
    'search: for r in 0i32..96 {
        for dx in -r..=r {
            for dz in -r..=r {
                if dx.abs().max(dz.abs()) != r {
                    continue;
                }
                let (x, z) = (bx + dx, bz + dz);
                for y in (min_y + 8..top(&world, x, z) - 24).rev() {
                    let air = |y| world.block(x, y, z) == world.air;
                    if air(y) && air(y + 1) && !air(y - 1) {
                        cave = Some(DVec3::new(
                            f64::from(x) + 0.5,
                            f64::from(y) + 1.62,
                            f64::from(z) + 0.5,
                        ));
                        break 'search;
                    }
                }
            }
        }
    }
    let cave = cave.ok_or("no cave near the centre")?;

    for &radius in &radii {
        for (name, camera) in [("surface", surface), ("cave", cave)] {
            let mut graph = Occlusion::new(min_y, sections);
            for &(key, v) in &visibilities {
                if in_view_distance(center, radius, key.0, key.2) {
                    graph.set(key, v);
                }
            }
            let searching = Instant::now();
            while graph.reach().is_none() {
                graph.update(camera, radius + 2);
                std::thread::sleep(Duration::from_millis(1));
            }
            let search = searching.elapsed();
            let rings = (radius as usize).div_ceil(8) + 1;
            let mut all = vec![Sum::default(); rings];
            let mut hidden = vec![Sum::default(); rings];
            let mut keys = Vec::new();
            for m in &meshed {
                if !in_view_distance(center, radius, m.key.0, m.key.2) {
                    continue;
                }
                let ring = m.ring.min(rings - 1);
                all[ring].add(m);
                keys.push(m.key);
                if !graph.contains(m.key) {
                    hidden[ring].add(m);
                }
            }
            let start = Instant::now();
            let reached = keys
                .iter()
                .filter(|&&k| graph.contains(std::hint::black_box(k)))
                .count();
            let check = start.elapsed();
            println!(
                "\nradius {radius}, {name} camera {camera:?}: {reached} of {} mesh jobs reached; search {:.1} ms, checking all {:.3} ms",
                keys.len(),
                search.as_secs_f64() * 1e3,
                check.as_secs_f64() * 1e3,
            );
            println!(
                "    ring |  jobs  unreached | non-empty unr. |     quads  unr. |       bytes  unr. |  mesher time  unr."
            );
            let (mut sum, mut sum_hidden) = (Sum::default(), Sum::default());
            for (i, (a, h)) in all.iter().zip(&hidden).enumerate() {
                if a.jobs == 0 {
                    continue;
                }
                report(&format!("{}-{}", i * 8, i * 8 + 8), *a, *h);
                for (to, from) in [(&mut sum, a), (&mut sum_hidden, h)] {
                    to.jobs += from.jobs;
                    to.sections += from.sections;
                    to.quads += from.quads;
                    to.bytes += from.bytes;
                    to.time += from.time;
                }
            }
            report("all", sum, sum_hidden);
            with_deferral(&graph, camera, center, radius, &meshed, min_y, sections);
        }
    }
    let total: Duration = meshed.iter().map(|m| m.time).sum();
    println!(
        "\nvisibility alone: {:.0} ms for {} jobs ({:.2} us each), full mesh {:.0} ms ({:.1} us each)",
        visibility_time.as_secs_f64() * 1e3,
        meshed.len(),
        visibility_time.as_secs_f64() * 1e6 / meshed.len() as f64,
        total.as_secs_f64() * 1e3,
        total.as_secs_f64() * 1e6 / meshed.len() as f64,
    );
    Ok(())
}
