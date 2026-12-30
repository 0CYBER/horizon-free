//! Meshes every section of a saved world's columns as the game's workers do
//! (`Mesher::mesh_reusing` + `SectionMesh::sort_solid`, compact records on),
//! and hashes every output: the oracle that a mesher change keeps each mesh
//! byte for byte, over real terrain.
//!
//!     cargo run --release -p horizon-client-lib --example meshing_world_bench -- \
//!         RESOURCES REGION_DIR [--variant default|pack|looks|ao|hollow|hidden|flat|greedy|all]
//!         [--repeats N] [--area NAME:CX,CZ,R]... [--states] [--hashes FILE]
//!
//! Only columns with all eight neighbours saved are meshed. `--states` adds a
//! synthetic level holding every block state, so every model is compared.
extern crate horizon_client_lib as horizon_client;

use horizon_client::{
    assets::Assets,
    biome::Biomes,
    blocks::BlockFacts,
    chunk::{Chunk, ColumnLayout},
    graphics::LeafCullingMode,
    mesher::{self, MeshScratch, MeshTables, Mesher, SectionMesh},
    models, save,
};
use horizon_core::biome::BiomeZoom;
use horizon_world::region::RegionFile;
use std::{
    collections::{BTreeMap, HashMap},
    io::Write,
    path::PathBuf,
    time::{Duration, Instant},
};

type Error = Box<dyn std::error::Error>;

fn fnv(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

/// Every output of a mesh (the `Debug` of the side ranges and meshlets, the
/// bytes of the arrays).
fn hash_mesh(mesh: &SectionMesh) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    macro_rules! slice {
        ($s:expr) => {{
            fnv(&mut h, &($s.len() as u64).to_le_bytes());
            fnv(&mut h, bytemuck::cast_slice::<_, u8>(&$s));
        }};
    }
    slice!(mesh.solid);
    slice!(mesh.translucent);
    slice!(mesh.packed);
    slice!(mesh.solid_sources);
    slice!(mesh.translucent_sources);
    slice!(mesh.solid_looks);
    slice!(mesh.translucent_looks);
    let rest = format!(
        "{} {:?} {:?} {:?} {:?} {} {} {:?} {:?}",
        mesh.visibility,
        mesh.block_entities,
        mesh.lights,
        mesh.sides,
        mesh.meshlets,
        mesh.narrow,
        mesh.packed_far,
        mesh.bounds,
        mesh.sprite_layers,
    );
    fnv(&mut h, rest.as_bytes());
    h
}

#[derive(Default, Clone, Copy)]
struct Sum {
    sections: usize,
    empty: usize,
    /// Time on the sections that came out without a quad.
    in_empty: Duration,
    quads: usize,
    mesh: Duration,
    sort: Duration,
}

struct Area {
    name: String,
    center: (i32, i32),
    radius: i32,
}

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = PathBuf::from(args.first().ok_or("RESOURCES")?);
    let region_dir = PathBuf::from(args.get(1).ok_or("REGION_DIR")?);
    let values = |name: &str| -> Vec<&String> {
        args.windows(2)
            .filter(|w| w[0] == name)
            .map(|w| &w[1])
            .collect()
    };
    let variant = values("--variant")
        .first()
        .map_or("default", |v| v.as_str());
    let repeats: usize = values("--repeats").first().map_or(Ok(1), |v| v.parse())?;
    let mut areas = Vec::new();
    for text in values("--area") {
        let (name, rest) = text.split_once(':').ok_or("NAME:CX,CZ,R")?;
        let n: Vec<i32> = rest.split(',').map(str::parse).collect::<Result<_, _>>()?;
        areas.push(Area {
            name: name.to_string(),
            center: (n[0], n[1]),
            radius: n[2],
        });
    }
    let assets = Assets::load(&root)?;
    let resources = horizon_client::resource_source::ResourceRoot::directory(root.clone());
    let render = assets.reload(&resources)?;
    let facts = BlockFacts::load(&root, &assets.registry)?;
    let visibility = models::load_visibility(&root, &assets.registry)?;
    let tables = MeshTables::new(&assets, &render, &facts, visibility.clone(), None)?;
    let biomes = Biomes::load(&resources)?;

    let mut chunks: HashMap<(i32, i32), Chunk> = HashMap::new();
    let mut files: Vec<_> = std::fs::read_dir(&region_dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    files.sort();
    for path in files
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "mca"))
    {
        let mut file = RegionFile::open(path)?;
        let keys: Vec<_> = file.chunks().map(|(at, _)| at).collect();
        for at in keys {
            // Only the columns asked for, and their neighbours.
            let wanted = areas.is_empty()
                || areas.iter().any(|a| {
                    (at.x - a.center.0).abs() <= a.radius + 1
                        && (at.z - a.center.1).abs() <= a.radius + 1
                });
            if !wanted {
                continue;
            }
            let Some(nbt) = file.read_nbt(at)? else {
                continue;
            };
            let chunk =
                save::decode_lit(&nbt, &assets.registry, &biomes, ColumnLayout::VANILLA, true);
            if let Some(chunk) = chunk {
                chunks.insert((at.x, at.z), chunk);
            }
        }
    }
    if args.iter().any(|a| a == "--states") {
        states_level(&assets, &mut chunks);
    }
    let mut keys: Vec<(i32, i32)> = chunks
        .keys()
        .copied()
        .filter(|&(x, z)| {
            (-1..=1).all(|dz| (-1..=1).all(|dx| chunks.contains_key(&(x + dx, z + dz))))
        })
        .collect();
    keys.sort_unstable();
    if keys.is_empty() {
        return Err("no column with all eight neighbours: nothing to compare".into());
    }
    println!("{} columns loaded, {} meshed", chunks.len(), keys.len());

    let variants: &[&str] = if variant == "all" {
        &[
            "default", "pack", "looks", "ao", "hollow", "hidden", "flat", "greedy",
        ]
    } else {
        std::slice::from_ref(&variant)
    };
    mesher::packed::pack_quads(true);
    mesher::narrow::narrow_quads(true);
    for &variant in variants {
        mesher::set_greedy_meshing(variant == "greedy");
        let mut mesher = Mesher {
            nether_shading: false,
            shader_pack_lighting: variant == "pack",
            separate_ao: variant == "ao",
            shader_pack: variant == "pack",
            looks: variant == "looks",
            assets: &assets,
            render: &render,
            tables: &tables,
            biomes: &biomes,
            visibility: visibility.clone(),
            zoom: BiomeZoom::new(0),
            blend_radius: 2,
            smooth_lighting: variant != "flat",
            cutout_leaves: variant != "flat",
            opaque_ice: variant == "flat",
            translucent_layers: &[],
            leaf_culling: match variant {
                "hollow" => LeafCullingMode::Hollow,
                "hidden" => LeafCullingMode::Hidden,
                _ => LeafCullingMode::Off,
            },
            hidden_states: &[],
            part_tables: &Default::default(),
            model_data: &[],
        };
        let mut scratch = MeshScratch::default();
        let mut recycled = SectionMesh::default();
        let mut sums: BTreeMap<String, Sum> = BTreeMap::new();
        let mut overall = 0xcbf2_9ce4_8422_2325u64;
        let mut hashes = match values("--hashes").first() {
            Some(path) => Some(std::io::BufWriter::new(std::fs::File::create(format!(
                "{path}.{variant}"
            ))?)),
            None => None,
        };
        for repeat in 0..repeats {
            for &(x, z) in &keys {
                let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                    std::array::from_fn(|dx| chunks.get(&(x + dx as i32 - 1, z + dz as i32 - 1)))
                });
                let center = region[1][1].expect("kept above");
                let area = areas
                    .iter()
                    .find(|a| {
                        (x - a.center.0).abs() <= a.radius && (z - a.center.1).abs() <= a.radius
                    })
                    .map_or("other", |a| a.name.as_str());
                for sy in 0..center.sections.len() as i32 {
                    let t = Instant::now();
                    let mut mesh = mesher.mesh_reusing(&region, sy, recycled, &mut scratch);
                    let meshed = t.elapsed();
                    let t = Instant::now();
                    mesh.sort_solid();
                    let sorted = t.elapsed();
                    let quads = (mesh.solid.len() + mesh.translucent.len()) / 4
                        + if mesh.solid.is_empty() {
                            mesh.packed.len()
                        } else {
                            0
                        };
                    let name = if center.min_y() + sy * 16 + 16 <= 48 {
                        "caves"
                    } else {
                        area
                    };
                    let sum = sums.entry(name.to_string()).or_default();
                    sum.sections += 1;
                    sum.empty += usize::from(quads == 0);
                    if quads == 0 {
                        sum.in_empty += meshed + sorted;
                    }
                    sum.quads += quads;
                    sum.mesh += meshed;
                    sum.sort += sorted;
                    if repeat == 0 {
                        let hash = hash_mesh(&mesh);
                        fnv(&mut overall, &hash.to_le_bytes());
                        if let Some(out) = &mut hashes {
                            writeln!(out, "{x} {sy} {z} {hash:016x} {quads}")?;
                        }
                    }
                    recycled = mesh;
                }
            }
        }
        if let Some(out) = &mut hashes {
            out.flush()?;
        }
        println!("variant {variant}: overall hash {overall:016x}");
        println!(
            "| area | sections | empty | quads | mesh ms | sort ms | us/section | us/non-empty | ms in empty |"
        );
        let mut all = Sum::default();
        for s in sums.values() {
            all.sections += s.sections;
            all.empty += s.empty;
            all.quads += s.quads;
            all.in_empty += s.in_empty;
            all.mesh += s.mesh;
            all.sort += s.sort;
        }
        sums.insert("TOTAL".to_string(), all);
        for (name, s) in &sums {
            let us = (s.mesh + s.sort).as_secs_f64() * 1e6;
            println!(
                "| {name} | {} | {} | {} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} |",
                s.sections / repeats,
                s.empty / repeats,
                s.quads / repeats,
                s.mesh.as_secs_f64() * 1e3 / repeats as f64,
                s.sort.as_secs_f64() * 1e3 / repeats as f64,
                us / s.sections as f64,
                us / (s.sections - s.empty).max(1) as f64,
                s.in_empty.as_secs_f64() * 1e3 / repeats as f64,
            );
        }
    }
    Ok(())
}

/// Every block state, four apart with solid and see-through neighbours between
/// some of them, lit unevenly: a 16x16-column level far from the world's.
fn states_level(assets: &Assets, chunks: &mut HashMap<(i32, i32), Chunk>) {
    const ORIGIN: i32 = 4000;
    const SIDE: i32 = 12;
    let registry = &assets.registry;
    let state = |name: &str| registry.default_state(name).expect("vanilla block").0;
    let fillers = [
        state("minecraft:stone"),
        state("minecraft:water"),
        state("minecraft:oak_leaves"),
        state("minecraft:glass"),
        state("minecraft:grass_block"),
        state("minecraft:oak_stairs"),
    ];
    let air = state("minecraft:air");
    for z in -1..=SIDE {
        for x in -1..=SIDE {
            let mut chunk = Chunk::empty(ORIGIN + x, ORIGIN + z);
            for (si, section) in chunk.sections.iter_mut().enumerate().skip(4).take(12) {
                let mut light = Box::new([0u8; 4096]);
                for (i, cell) in light.iter_mut().enumerate() {
                    let sky = ((i * 7 + si * 3 + (i >> 5)) % 16) as u8;
                    let block = ((i * 5 + si + (i >> 9)) % 16) as u8;
                    *cell = (sky << 4) | block;
                }
                std::sync::Arc::make_mut(section).light =
                    horizon_client::chunk::Light::full(&light);
            }
            chunks.insert((ORIGIN + x, ORIGIN + z), chunk);
        }
    }
    let mut id = 0u32;
    let mut y = 4;
    'all: loop {
        for wz in (1..SIDE * 16).step_by(3) {
            for wx in (1..SIDE * 16).step_by(3) {
                if registry
                    .state(horizon_world::registry::BlockStateId(id))
                    .is_none()
                {
                    break 'all;
                }
                let chunk = chunks
                    .get_mut(&(ORIGIN + wx / 16, ORIGIN + wz / 16))
                    .expect("made above");
                chunk.set(wx & 15, y, wz & 15, id);
                let filler = fillers[(id as usize) % fillers.len()];
                match id % 4 {
                    0 => {}
                    1 => {
                        chunk.set(wx & 15, y - 1, wz & 15, filler);
                    }
                    2 => {
                        // The twin may lie in the next column.
                        chunks
                            .get_mut(&(ORIGIN + (wx + 1) / 16, ORIGIN + wz / 16))
                            .expect("made above")
                            .set((wx + 1) & 15, y, wz & 15, id);
                    }
                    _ => {
                        chunk.set(
                            wx & 15,
                            y + 1,
                            wz & 15,
                            if filler == air { air } else { filler },
                        );
                    }
                }
                id += 1;
            }
        }
        y += 3;
    }
    println!("{id} block states placed up to y {y}");
}
