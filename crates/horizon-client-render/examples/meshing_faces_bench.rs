//! Deterministic mesher face/UV/geometry bench (W2-01).
//!
//! Builds real sections from the prepared vanilla resources (solid terrain,
//! transparent/leaves/glass, fluids at several levels, caves and a mixed
//! volume), meshes each through `Mesher::mesh_reusing`, then times
//! `SectionMesh::sort_solid` (side sorting + the compact `packed` layout)
//! separately. Every repeat hashes the sorted vertex bytes, the `packed`
//! records, side ends/planes, visibility and bounds; a repeat whose hash
//! differs from the first makes the process exit nonzero, so base and branch
//! binaries can be compared byte-for-byte at the fixed seed.
//!
//! ```text
//! cargo run --profile fast -p horizon-client-render --example meshing_faces_bench -- \
//!     [--resources DIR] [--repeats N] [--small] [--json] [--seed N]
//! ```
//! Resources come from `--resources`, else `$HORIZON_TEST_RESOURCES`, else
//! `~/.local/horizon-client/26.3`, else `../../.local/horizon-client/26.3`
//! relative to this crate.
use horizon_client_render::{
    assets::Assets,
    biome::Biomes,
    blocks::BlockFacts,
    chunk::{Chunk, MIN_Y},
    graphics::LeafCullingMode,
    mesher::{MeshScratch, MeshTables, Mesher, SectionMesh, packed},
    models,
    resource_source::ResourceRoot,
};
use horizon_core::biome::BiomeZoom;
use std::time::Instant;

const SEED: u64 = 0x0C0F_FEE1_5600_D1E5;

fn next_rand(state: &mut u64) -> u64 {
    // xorshift64*: fixed sequence, identical on every run and branch.
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

fn cell_hash(seed: u64, x: i32, y: i32, z: i32) -> u64 {
    let mut h = seed
        ^ (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as u64)
            .wrapping_add(0x100)
            .wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ (z as u64).wrapping_mul(0x1656_667B_19E3_7793);
    next_rand(&mut h)
}

struct Palette {
    stone: u32,
    dirt: u32,
    grass: u32,
    sand: u32,
    cobble: u32,
    planks: u32,
    bricks: u32,
    bedrock: u32,
    log: u32,
    glass: u32,
    leaves: u32,
    ice: u32,
    slab: u32,
    stairs: u32,
    coal_ore: u32,
    water: [u32; 8],
    lava: [u32; 4],
}

impl Palette {
    fn load(assets: &Assets) -> Self {
        let reg = &assets.registry;
        let state = |name: &str| -> u32 {
            reg.default_state(name)
                .unwrap_or_else(|| panic!("bench block {name} missing from registry"))
                .0
        };
        let levelled = |name: &str, levels: &[&str]| -> Vec<u32> {
            levels
                .iter()
                .map(|level| {
                    reg.tolerant_state_id(name, &[("level", level)])
                        .unwrap_or_else(|| panic!("bench state {name} level={level} missing"))
                        .0
                })
                .collect()
        };
        let water = levelled("minecraft:water", &["0", "1", "2", "3", "4", "5", "6", "7"]);
        let lava = levelled("minecraft:lava", &["0", "1", "2", "3"]);
        Self {
            stone: state("minecraft:stone"),
            dirt: state("minecraft:dirt"),
            grass: state("minecraft:grass_block"),
            sand: state("minecraft:sand"),
            cobble: state("minecraft:cobblestone"),
            planks: state("minecraft:oak_planks"),
            bricks: state("minecraft:stone_bricks"),
            bedrock: state("minecraft:bedrock"),
            log: state("minecraft:oak_log"),
            glass: state("minecraft:glass"),
            leaves: state("minecraft:oak_leaves"),
            ice: state("minecraft:ice"),
            slab: state("minecraft:stone_brick_slab"),
            stairs: state("minecraft:stone_brick_stairs"),
            coal_ore: state("minecraft:coal_ore"),
            water: water.try_into().expect("eight water levels"),
            lava: lava.try_into().expect("four lava levels"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Solid,
    Transparent,
    Fluid,
    Cave,
    Mixed,
}

impl Scenario {
    fn name(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Transparent => "transparent",
            Self::Fluid => "fluid",
            Self::Cave => "cave",
            Self::Mixed => "mixed",
        }
    }
    const ALL: [Self; 5] = [
        Self::Solid,
        Self::Transparent,
        Self::Fluid,
        Self::Cave,
        Self::Mixed,
    ];
}

/// The block at world `(x, y, z)` (y section-local in `0..16`) of a scenario, or 0 (air).
fn block_at(p: &Palette, seed: u64, s: Scenario, x: i32, y: i32, z: i32) -> u32 {
    let h = cell_hash(seed, x, y, z);
    let r = |m: u64| (h % m) as u32;
    match s {
        Scenario::Solid => {
            let height = 4 + (cell_hash(seed ^ 0x51D, x, 0, z) % 5) as i32;
            if y < height {
                if y == 0 {
                    p.bedrock
                } else if y == height - 1 {
                    match r(4) {
                        0 => p.grass,
                        1 => p.sand,
                        2 => p.bricks,
                        _ => p.stone,
                    }
                } else if y == height - 2 {
                    p.dirt
                } else {
                    match r(3) {
                        0 => p.cobble,
                        _ => p.stone,
                    }
                }
            } else if y == height {
                match r(16) {
                    0 => p.slab,
                    1 => p.stairs,
                    2 => p.log,
                    _ => 0,
                }
            } else if y == height + 1 && r(23) == 0 {
                p.leaves
            } else {
                0
            }
        }
        Scenario::Transparent => {
            if y < 3 {
                return if y == 2 { p.stone } else { p.dirt };
            }
            match r(10) {
                0 | 1 => p.glass,
                2 | 3 => p.ice,
                4..=6 => p.leaves,
                7 => p.planks,
                _ => 0,
            }
        }
        Scenario::Fluid => {
            if y < 4 {
                return match r(5) {
                    0 => p.cobble,
                    _ => p.stone,
                };
            }
            if x >= 4 && z >= 4 {
                // Lava pool in the south-east quadrant.
                if y == 4 {
                    return p.lava[(r(4)) as usize];
                }
                return 0;
            }
            if y == 4 {
                let level = ((x.div_euclid(4) + z.div_euclid(4)).rem_euclid(8)) as usize;
                return p.water[level];
            }
            if y == 5 {
                // Shallower sheet over part of the pool and a falling column.
                if (x < 0 && r(3) == 0) || (x == 2 && z == 2) {
                    return p.water[7];
                }
            }
            if y == 6 && x == 2 && z == 2 {
                return p.water[3];
            }
            if (x == 15 || z == 15) && y <= 6 {
                return p.glass;
            }
            0
        }
        Scenario::Cave => {
            // Carved winding tunnel around y=7..8 plus random pockets.
            let tunnel_z = 8 + ((x >> 2) & 3) - 2;
            let in_tunnel = (y == 7 || y == 8) && (z - tunnel_z).abs() <= 1;
            let pocket = r(100) < 16;
            if in_tunnel || pocket {
                if y == 6 && r(9) == 0 { p.water[0] } else { 0 }
            } else if r(37) == 0 {
                p.coal_ore
            } else if y == 0 {
                p.bedrock
            } else {
                p.stone
            }
        }
        Scenario::Mixed => {
            if r(100) >= 62 {
                return 0;
            }
            match r(12) {
                0 => p.glass,
                1 => p.leaves,
                2 => p.ice,
                3 => p.water[(r(8)) as usize],
                4 => p.lava[(r(4)) as usize],
                5 => p.sand,
                6 => p.dirt,
                7 => p.grass,
                8 => p.slab,
                9 => p.stairs,
                10 => p.cobble,
                _ => p.stone,
            }
        }
    }
}

/// A 3x3 chunk region whose pattern is continuous in world coordinates.
fn build_region(p: &Palette, seed: u64, s: Scenario) -> ([[Option<Chunk>; 3]; 3], i32) {
    let probe = Chunk::empty(0, 0);
    let min_y = probe.min_y();
    let sy = 4.min((probe.sections.len() as i32) - 1);
    let base_y = min_y + sy * 16;
    debug_assert_eq!(base_y, MIN_Y + sy * 16);
    let mut chunks: Vec<Chunk> = Vec::with_capacity(9);
    for dz in -1..=1 {
        for dx in -1..=1 {
            let mut c = Chunk::empty(dx, dz);
            for lz in 0..16 {
                for lx in 0..16 {
                    let (wx, wz) = (dx * 16 + lx, dz * 16 + lz);
                    for ly in 0..16 {
                        let b = block_at(p, seed, s, wx, ly, wz);
                        if b != 0 {
                            c.set(lx, base_y + ly, lz, b);
                        }
                    }
                }
            }
            chunks.push(c);
        }
    }
    let mut region: [[Option<Chunk>; 3]; 3] = Default::default();
    for (i, c) in chunks.into_iter().enumerate() {
        region[i / 3][i % 3] = Some(c);
    }
    // The caller builds the borrowed view with `region_refs` while `region` lives.
    (region, sy)
}

fn region_refs(region: &[[Option<Chunk>; 3]; 3]) -> [[Option<&Chunk>; 3]; 3] {
    std::array::from_fn(|rz| std::array::from_fn(|rx| region[rz][rx].as_ref()))
}

/// FNV-1a over the mesh's byte image: sorted solid/translucent vertices,
/// `packed` records, side ends and planes, visibility and bounds.
struct Hasher(u64);
impl Hasher {
    fn bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    fn word(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
}

fn hash_mesh(mesh: &SectionMesh) -> u64 {
    let mut h = Hasher(0xcbf2_9ce4_8422_2325);
    h.word(mesh.solid.len() as u64);
    h.word(mesh.translucent.len() as u64);
    h.word(mesh.packed.len() as u64);
    h.bytes(bytemuck::cast_slice::<_, u8>(&mesh.solid));
    h.bytes(bytemuck::cast_slice::<_, u8>(&mesh.translucent));
    for rec in &mesh.packed {
        for w in rec {
            h.word(u64::from(*w));
        }
    }
    for n in 0..14 {
        h.word(u64::from(mesh.sides.part_end(n)));
    }
    for b in 0..7 {
        h.word(u64::from(mesh.sides.bucket_plane(b).to_bits()));
    }
    h.word(mesh.visibility);
    match mesh.bounds {
        Some([lo, hi]) => {
            h.word(1);
            for v in [lo, hi] {
                for c in [v.x, v.y, v.z] {
                    h.word(u64::from(c.to_bits()));
                }
            }
        }
        None => h.word(0),
    }
    for &(pos, id) in mesh.block_entities.iter().chain(&mesh.lights) {
        for c in pos {
            h.word(u64::from(c as u32));
        }
        h.word(u64::from(id));
    }
    h.0
}

fn median_ms(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    if n == 0 {
        return 0.0;
    }
    if n % 2 == 1 {
        samples[n / 2]
    } else {
        (samples[n / 2 - 1] + samples[n / 2]) / 2.0
    }
}

struct Row {
    name: &'static str,
    mesh_ms: f64,
    sort_ms: f64,
    solid_vertices: usize,
    translucent_vertices: usize,
    packed_records: usize,
    hash: u64,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut json = false;
    let mut small = false;
    let mut repeats: usize = 5;
    let mut inner: usize = 20;
    let mut seed = SEED;
    let mut resources: Option<std::path::PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json = true,
            "--small" => {
                small = true;
                repeats = 3;
                inner = 30;
            }
            "--repeats" => {
                i += 1;
                repeats = args[i].parse().expect("--repeats needs a number");
            }
            "--seed" => {
                i += 1;
                seed = args[i].parse().expect("--seed needs a number");
            }
            "--resources" => {
                i += 1;
                resources = Some(std::path::PathBuf::from(&args[i]));
            }
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    if repeats == 0 || inner == 0 {
        eprintln!("--repeats and --small inner count must be positive");
        std::process::exit(2);
    }
    let root = resources
        .or_else(|| std::env::var_os("HORIZON_TEST_RESOURCES").map(std::path::PathBuf::from))
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
            let home_path = home.unwrap_or_default().join(".local/horizon-client/26.3");
            if home_path.exists() {
                home_path
            } else {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/horizon-client/26.3")
            }
        });
    if !root.exists() {
        eprintln!(
            "vanilla resources not found at {} (pass --resources or set HORIZON_TEST_RESOURCES)",
            root.display()
        );
        std::process::exit(2);
    }
    let assets = Assets::load(&root).expect("load assets");
    let facts = BlockFacts::load(&root, &assets.registry).expect("load block facts");
    let biomes = Biomes::load(&ResourceRoot::directory(root.to_path_buf())).expect("load biomes");
    let render = assets
        .reload(&ResourceRoot::directory(root.to_path_buf()))
        .expect("reload render assets");
    let visibility = models::load_visibility(&root, &assets.registry).expect("load visibility");
    let tables =
        MeshTables::new(&assets, &render, &facts, visibility.clone(), None).expect("mesh tables");
    let palette = Palette::load(&assets);
    // Exercise the compact layout sort_solid builds while the renderer reads it.
    packed::pack_quads(true);

    let mut mesher = Mesher {
        nether_shading: false,
        shader_pack_lighting: false,
        separate_ao: false,
        shader_pack: false,
        looks: false,
        assets: &assets,
        render: &render,
        tables: &tables,
        biomes: &biomes,
        visibility: visibility.clone(),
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

    let mut rows: Vec<Row> = Vec::new();
    let mut scratch = MeshScratch::default();
    let mut out = SectionMesh::default();
    for scenario in Scenario::ALL {
        let (region, sy) = build_region(&palette, seed, scenario);
        let refs = region_refs(&region);
        let mut mesh_samples: Vec<f64> = Vec::with_capacity(repeats);
        let mut sort_samples: Vec<f64> = Vec::with_capacity(repeats);
        let mut expected_hash: Option<u64> = None;
        let mut counts = (0usize, 0usize, 0usize);
        for repeat in 0..repeats {
            let mut mesh_ms = 0.0f64;
            let mut sort_ms = 0.0f64;
            for _ in 0..inner {
                let t = Instant::now();
                out = mesher.mesh_reusing(&refs, sy, out, &mut scratch);
                mesh_ms += t.elapsed().as_secs_f64() * 1e3;
                let t = Instant::now();
                out.sort_solid();
                sort_ms += t.elapsed().as_secs_f64() * 1e3;
                counts = (out.solid.len(), out.translucent.len(), out.packed.len());
            }
            mesh_samples.push(mesh_ms / inner as f64);
            sort_samples.push(sort_ms / inner as f64);
            let h = hash_mesh(&out);
            match expected_hash {
                None => expected_hash = Some(h),
                Some(e) if e != h => {
                    eprintln!(
                        "HASH MISMATCH scenario={} repeat={repeat}: {h:016x} != {e:016x}",
                        scenario.name()
                    );
                    std::process::exit(3);
                }
                _ => {}
            }
        }
        if counts.0 + counts.1 == 0 {
            eprintln!("scenario {} produced no vertices", scenario.name());
            std::process::exit(4);
        }
        rows.push(Row {
            name: scenario.name(),
            mesh_ms: median_ms(mesh_samples),
            sort_ms: median_ms(sort_samples),
            solid_vertices: counts.0,
            translucent_vertices: counts.1,
            packed_records: counts.2,
            hash: expected_hash.expect("at least one repeat"),
        });
    }

    if json {
        let mut s = String::from("{\"seed\":");
        s.push_str(&seed.to_string());
        s.push_str(",\"small\":");
        s.push_str(&small.to_string());
        s.push_str(",\"repeats\":");
        s.push_str(&repeats.to_string());
        s.push_str(",\"inner\":");
        s.push_str(&inner.to_string());
        s.push_str(",\"scenarios\":[");
        for (k, r) in rows.iter().enumerate() {
            if k > 0 {
                s.push(',');
            }
            s.push_str(&format!(
                "{{\"name\":\"{}\",\"mesh_ms\":{:.4},\"sort_ms\":{:.4},\"solid_vertices\":{},\"translucent_vertices\":{},\"packed_records\":{},\"hash\":\"{:016x}\"}}",
                r.name, r.mesh_ms, r.sort_ms, r.solid_vertices, r.translucent_vertices,
                r.packed_records, r.hash
            ));
        }
        s.push_str("]}");
        println!("{s}");
    } else {
        println!("# meshing_faces_bench seed={seed} small={small} repeats={repeats} inner={inner}");
        println!(
            "| scenario | mesh ms | sort+pack ms | solid verts | translucent verts | packed | hash |"
        );
        println!("|---|---|---|---|---|---|---|");
        for r in &rows {
            println!(
                "| {} | {:.4} | {:.4} | {} | {} | {} | {:016x} |",
                r.name,
                r.mesh_ms,
                r.sort_ms,
                r.solid_vertices,
                r.translucent_vertices,
                r.packed_records,
                r.hash
            );
        }
    }
}
