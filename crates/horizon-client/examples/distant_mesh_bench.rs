//! What Simplify Chunks Past saves on real terrain: a forest, a plains and an ocean area are
//! generated and lit, then every section of each is meshed in full, with each of its two
//! simplifications alone, and with both.
//!
//!     cargo run --release -p horizon-client-lib --example distant_mesh_bench -- \
//!         .local/horizon-client/26.4.1 [--seed 1234] [--radius 8] [--repeats 5]
//!
//! Quads and bytes are of the CPU meshes; the time is the mesher's thread CPU time for the
//! whole area, the median of `--repeats` passes. Nothing is drawn.
extern crate horizon_client_lib as horizon_client;
#[path = "../src/test_resources.rs"]
mod test_resources;
use horizon_client::{
    assets::Assets,
    biome::Biomes,
    blocks::BlockFacts,
    chunk::Chunk,
    graphics::LeafCullingMode,
    light::LightTables,
    mesher::{MeshScratch, MeshTables, Mesher, SectionMesh, TerrainVertex, packed},
    models,
    spans::thread_cpu,
    streaming::{Streaming, WorkerContext},
    vanillagen::{TerrainResources, VanillaTerrain},
    world::World,
};
use horizon_core::biome::BiomeZoom;
use horizon_world::native_load_context::DataLoadOrigin;
use horizon_world::registry::BlockStateId;
use std::{path::PathBuf, sync::Arc, time::Duration};

type Error = Box<dyn std::error::Error>;

fn flag<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> T {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1)?.parse().ok())
        .unwrap_or(default)
}

/// The nearest chunk to the origin, on a grid 16 chunks apart, around which the biome is
/// `wanted` nearly everywhere.
fn area(terrain: &VanillaTerrain, wanted: &str, radius: i32) -> Option<(i32, i32)> {
    for ring in 0..200i32 {
        for x in -ring..=ring {
            for z in -ring..=ring {
                if x.abs().max(z.abs()) != ring {
                    continue;
                }
                let (cx, cz) = (x * 16, z * 16);
                let quarts: Vec<[i32; 3]> = (-radius..=radius)
                    .step_by(4)
                    .flat_map(|dx| {
                        (-radius..=radius)
                            .step_by(4)
                            .map(move |dz| [(cx + dx) * 4, 16, (cz + dz) * 4])
                    })
                    .collect();
                let found = terrain.noise_biomes(&quarts);
                let matching = found
                    .iter()
                    .filter(|b| b.as_deref().is_some_and(|b| b.ends_with(wanted)))
                    .count();
                if matching * 10 >= found.len() * 8 {
                    return Some((cx, cz));
                }
            }
        }
    }
    None
}

/// (name, small plants dropped, leaves solid).
const VARIANTS: [(&str, bool, bool); 4] = [
    ("full", false, false),
    ("no plants", true, false),
    ("solid leaves", false, true),
    ("distant (both)", true, true),
];

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().collect();
    let root = PathBuf::from(args.get(1).ok_or("usage: distant_mesh_bench <resources>")?);
    let seed: i64 = flag(&args, "--seed", 1234);
    let radius: i32 = flag(&args, "--radius", 8);
    let repeats: usize = flag(&args, "--repeats", 5);

    let assets = Arc::new(Assets::load(&root)?);
    let resources = horizon_assets::resource_source::ResourceRoot::directory(root.clone());
    let render = Arc::new(assets.reload(&resources)?);
    let facts = BlockFacts::load(&root, &assets.registry)?;
    let visibility = models::load_visibility(&root, &assets.registry)?;
    let biomes = Arc::new(Biomes::load(&resources)?);
    let context = Arc::new(WorkerContext {
        tables: Arc::new(MeshTables::new(
            &assets,
            &render,
            &facts,
            visibility.clone(),
            None,
        )?),
        light: Arc::new(LightTables::load(&root, &assets.registry, &facts)?),
        biomes: biomes.clone(),
        assets: assets.clone(),
        render: render.clone(),
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
    });
    let item_data = test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad)?;
    let terrain = || {
        VanillaTerrain::new(
            TerrainResources {
                data: None,
                dir: &root.join("worldgen"),
                registry: &assets.registry,
                biomes: &biomes,
                item_data: &item_data,
            },
            seed,
        )
    };
    packed::pack_quads(true);
    let finder = terrain()?;
    for wanted in ["forest", "plains", "ocean"] {
        let center = area(&finder, wanted, radius).ok_or("no such area near the origin")?;
        let mut streaming = Streaming::new(Arc::new(terrain()?), context.clone(), 16);
        streaming.mesh = false;
        streaming.center = center;
        // Streaming finishes a circle: wide enough to hold the square's corners and their
        // neighbours.
        streaming.radius = radius * 3 / 2 + 3;
        let mut world = World::new(BlockStateId(0), 0);
        let columns: Vec<(i32, i32)> = (center.0 - radius..=center.0 + radius)
            .flat_map(|x| (center.1 - radius..=center.1 + radius).map(move |z| (x, z)))
            .collect();
        let ready = |world: &World| {
            columns.iter().all(|&(x, z)| {
                (-1..=1).all(|dx| {
                    (-1..=1).all(|dz| world.chunks.get(&(x + dx, z + dz)).is_some_and(|c| c.lit))
                })
            })
        };
        let started = std::time::Instant::now();
        while !ready(&world) {
            if started.elapsed() > Duration::from_secs(600) {
                return Err("the area did not light".into());
            }
            let _ = streaming.update(&mut world);
            streaming.wait(Duration::from_millis(2));
        }
        println!(
            "\n{wanted}: seed {seed}, centre chunk {} {}, {} columns",
            center.0,
            center.1,
            columns.len()
        );
        println!("| mesh | quads | bytes | mesher CPU ms |");
        println!("| --- | ---: | ---: | ---: |");
        let mut mesher = Mesher {
            nether_shading: false,
            shader_pack_lighting: false,
            separate_ao: false,
            shader_pack: false,
            looks: false,
            assets: &assets,
            render: &render,
            tables: &context.tables,
            biomes: &biomes,
            visibility: visibility.clone(),
            zoom: BiomeZoom::new(seed),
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
        let mut mesh = SectionMesh::default();
        // The variants take turns, so that a slow stretch of the machine hits all of them.
        let mut counts = [(0usize, 0usize); VARIANTS.len()];
        let mut times = vec![Vec::new(); VARIANTS.len()];
        for _ in 0..repeats {
            for (i, &(_, drop_plants, solid_leaves)) in VARIANTS.iter().enumerate() {
                scratch.drop_small_plants = drop_plants;
                scratch.seal_leaf_borders = solid_leaves;
                mesher.cutout_leaves = !solid_leaves;
                let (mut quads, mut bytes) = (0, 0);
                let start = thread_cpu().unwrap_or_default();
                for &(x, z) in &columns {
                    let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                        std::array::from_fn(|dx| {
                            world
                                .chunks
                                .get(&(x + dx as i32 - 1, z + dz as i32 - 1))
                                .map(|c| &**c)
                        })
                    });
                    let column = region[1][1].expect("generated");
                    for (sy, section) in column.sections.iter().enumerate() {
                        if section.is_uniform(0) {
                            continue;
                        }
                        mesh = mesher.mesh_reusing(&region, sy as i32, mesh, &mut scratch);
                        mesh.sort_solid();
                        let vertices = mesh.solid.len() + mesh.translucent.len();
                        quads += vertices / 4 + mesh.packed.len();
                        bytes += vertices * size_of::<TerrainVertex>()
                            + size_of_val(mesh.packed.as_slice());
                    }
                }
                times[i].push(thread_cpu().unwrap_or_default().saturating_sub(start));
                counts[i] = (quads, bytes);
            }
        }
        for (i, (name, ..)) in VARIANTS.iter().enumerate() {
            times[i].sort();
            let ms = times[i][times[i].len() / 2].as_secs_f64() * 1e3;
            let (quads, bytes) = counts[i];
            let change = |value: usize, full: usize| (value as f64 / full as f64 - 1.0) * 100.0;
            let full_ms = times[0][times[0].len() / 2].as_secs_f64() * 1e3;
            println!(
                "| {} | {quads} ({:+.1}%) | {bytes} ({:+.1}%) | {ms:.1} ({:+.1}%) |",
                name,
                change(quads, counts[0].0),
                change(bytes, counts[0].1),
                (ms / full_ms - 1.0) * 100.0,
            );
        }
    }
    Ok(())
}
