//! Deterministic in-process section-meshing bench.
//!
//! Builds fixed-seed 3x3 chunk regions from the real vanilla resources
//! (empty, uniform solid, noisy surface, caves crossing section corners,
//! transparent/fluid neighbours, a weighted mixed random section, and
//! block-entity/lamp scatter), then repeatedly meshes the centre section
//! (`sy = 4`, world y 0..16) through the workers' path:
//! `Mesher::mesh_reusing` (scratch + output buffers recycled) followed by
//! `SectionMesh::sort_solid`. Each phase is timed separately, per scenario.
//! A hash over the solid/translucent vertex bytes, the packed records, the
//! shader sources/looks and the block-entity/light lists is computed for
//! every repeat and must match the warmup repeat; a mismatch (or a missing
//! resource/backend state) exits non-zero. This hash is the byte-identity
//! oracle for A/B comparisons: base and branch binaries must print it
//! unchanged at the same `--seed`, unless the branch changes the packed layout:
//! the hash covers its bytes.
//!
//! `cargo run --profile fast -p horizon-client-render --example meshing_bench --
//!   [--resources DIR] [--repeats N] [--seed N] [--json] [--small] [--only NAME]`
//!
//! `--small` defaults to one timed repeat (for callgrind): `valgrind
//! --tool=callgrind --callgrind-out-file=... meshing_bench --small --json`.
//! Resources resolve from `--resources`, else `$HORIZON_MESH_TEST_RESOURCES`,
//! else `$HORIZON_TEST_RESOURCES`, else `~/.local/horizon-client/26.3`.
use horizon_client_render::{
    assets::{Assets, RenderAssets},
    biome::Biomes,
    blocks::BlockFacts,
    chunk::{Chunk, Light},
    graphics::LeafCullingMode,
    mesher::{MeshScratch, MeshTables, Mesher, SectionMesh},
    models,
    resource_source::ResourceRoot,
};
use horizon_core::biome::BiomeZoom;
use std::{
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant},
};

const SEED: u64 = 0x004d_4553_4828_2603;
const SY: i32 = 4;

struct Opts {
    resources: Option<PathBuf>,
    repeats: usize,
    seed: u64,
    json: bool,
    small: bool,
    only: Option<String>,
}

fn parse_opts() -> Result<Opts, String> {
    let mut o = Opts {
        resources: None,
        repeats: 5,
        seed: SEED,
        json: false,
        small: false,
        only: None,
    };
    let mut repeats_explicit = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => o.json = true,
            "--small" => o.small = true,
            "--resources" | "--seed" | "--repeats" | "--only" => {
                let v = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
                match arg.as_str() {
                    "--resources" => o.resources = Some(PathBuf::from(v)),
                    "--seed" => o.seed = v.parse().map_err(|e| format!("--seed: {e}"))?,
                    "--repeats" => {
                        o.repeats = v.parse().map_err(|e| format!("--repeats: {e}"))?;
                        repeats_explicit = true;
                    }
                    _ => o.only = Some(v),
                }
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    // `--small` defaults to one timed repeat, but an explicit `--repeats`
    // (even `--repeats 5`) is the caller's choice and stays.
    if o.small && !repeats_explicit {
        o.repeats = 1;
    }
    if o.repeats == 0 {
        return Err("--repeats must be >= 1".into());
    }
    Ok(o)
}

fn resources(opts: &Opts) -> Result<PathBuf, String> {
    if let Some(p) = &opts.resources {
        return Ok(p.clone());
    }
    for var in ["HORIZON_MESH_TEST_RESOURCES", "HORIZON_TEST_RESOURCES"] {
        if let Some(v) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(v));
        }
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(home).join(".local/horizon-client/26.3");
        if p.exists() {
            return Ok(p);
        }
    }
    Ok(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.3"))
}

/// splitmix64 of the seed + cell coordinates: the same cell gets the same
/// value in every chunk it is set through, on every run and branch.
fn cell_hash(seed: u64, x: i32, y: i32, z: i32) -> u64 {
    let mut h = seed
        ^ (x as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ (y as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f)
        ^ (z as u64).wrapping_mul(0x1656_67b1_9e37_79f9);
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

#[derive(Clone, Copy)]
struct Palette {
    air: u32,
    stone: u32,
    dirt: u32,
    grass: u32,
    sand: u32,
    cobble: u32,
    planks: u32,
    leaves: u32,
    glass: u32,
    ice: u32,
    water: u32,
    lava: u32,
    chest: u32,
    furnace: u32,
    lantern: u32,
    beacon: u32,
}

fn palette(assets: &Assets) -> Result<Palette, String> {
    let reg = &assets.registry;
    // Every palette state is load-bearing for the fixtures: a missing one
    // (say `minecraft:glass`) must fail the bench loudly, never silently
    // bench air under its name and report success.
    let state = |name: &str| -> Result<u32, String> {
        reg.default_state(name)
            .map(|id| id.0)
            .ok_or_else(|| format!("no default state for {name} in the resources"))
    };
    Ok(Palette {
        air: state("minecraft:air")?,
        stone: state("minecraft:stone")?,
        dirt: state("minecraft:dirt")?,
        grass: state("minecraft:grass_block")?,
        sand: state("minecraft:sand")?,
        cobble: state("minecraft:cobblestone")?,
        planks: state("minecraft:oak_planks")?,
        leaves: state("minecraft:oak_leaves")?,
        glass: state("minecraft:glass")?,
        ice: state("minecraft:ice")?,
        water: state("minecraft:water")?,
        lava: state("minecraft:lava")?,
        chest: state("minecraft:chest")?,
        furnace: state("minecraft:furnace")?,
        lantern: state("minecraft:sea_lantern")?,
        beacon: state("minecraft:beacon")?,
    })
}

const SCENARIOS: &[&str] = &[
    "empty",
    "solid_uniform",
    "surface",
    "caves_corners",
    "transparent_fluid",
    "mixed_random",
    "block_entities",
];

fn block(seed: u64, scenario: &str, p: Palette, x: i32, y: i32, z: i32) -> u32 {
    let h = cell_hash(seed, x, y, z);
    match scenario {
        "empty" => p.air,
        "solid_uniform" => {
            if (0..16).contains(&y) {
                p.stone
            } else {
                p.air
            }
        }
        "surface" => {
            let top = 6
                + (cell_hash(seed ^ 0x51f7, x >> 2, 0, z >> 2) % 5) as i32
                + (cell_hash(seed ^ 0x9a3, x, 0, z) % 2) as i32;
            if y < top - 3 {
                p.stone
            } else if y < top {
                p.dirt
            } else if y == top {
                p.grass
            } else {
                p.air
            }
        }
        "caves_corners" => {
            if y >= 13 {
                return if h.is_multiple_of(11) { p.dirt } else { p.air };
            }
            // A horizontal tunnel along x at z in -1..=1, y 5..=6, crossing
            // both vertical borders, plus spherical pockets (two of them
            // centred on section corners) and a coarse 3-D checker carve.
            let tunnel = (-1..=1).contains(&z) && (5..=6).contains(&y);
            let pocket = |cx: i32, cy: i32, cz: i32, r2: i32| {
                (x - cx).pow(2) + (y - cy).pow(2) + (z - cz).pow(2) <= r2
            };
            let carved = tunnel
                || pocket(-16, 8, -16, 20)
                || pocket(16, 4, 16, 14)
                || pocket(4, 9, -3, 9)
                || (cell_hash(seed ^ 0xc0a7, x >> 3, y >> 2, z >> 3).is_multiple_of(6) && y < 10);
            if carved {
                p.air
            } else if y == 12 {
                p.grass
            } else {
                p.stone
            }
        }
        "transparent_fluid" => {
            if y < 4 {
                p.stone
            } else if y == 4 && x >= 8 {
                p.sand
            } else if (5..=8).contains(&y) && x < 0 && z < 8 {
                // Water pool against the west/north borders.
                if y == 8 && h.is_multiple_of(7) {
                    p.air
                } else {
                    p.water
                }
            } else if (5..=6).contains(&y) && x >= 10 && z >= 10 {
                p.lava
            } else if y == 5 && z == 0 {
                p.glass
            } else if (10..=13).contains(&y)
                && (x + 16).rem_euclid(9) < 5
                && (z + 16).rem_euclid(9) < 5
                && !h.is_multiple_of(5)
            {
                p.leaves
            } else if y == 9 && x.rem_euclid(8) == 0 && z.rem_euclid(8) == 0 {
                p.ice
            } else if (5..=7).contains(&y) && x == 8 && (2..6).contains(&z) {
                p.glass
            } else {
                p.air
            }
        }
        "mixed_random" => {
            let r = h % 100;
            if r < 50 {
                p.stone
            } else if r < 62 {
                p.dirt
            } else if r < 69 {
                p.grass
            } else if r < 75 {
                p.sand
            } else if r < 80 {
                p.planks
            } else if r < 85 {
                p.cobble
            } else if r < 90 {
                p.leaves
            } else if r < 94 {
                p.glass
            } else if r < 97 {
                p.water
            } else {
                p.air
            }
        }
        "block_entities" => {
            if y < 4 {
                p.stone
            } else if y == 4 {
                p.planks
            } else if y == 5 {
                match (x.rem_euclid(8), z.rem_euclid(8)) {
                    (1, 1) => p.chest,
                    (4, 2) => p.furnace,
                    (6, 6) => p.lantern,
                    (2, 6) => p.beacon,
                    _ => p.air,
                }
            } else if y == 6 && x == 3 && z == 3 {
                // An enclosed lamp/be pair inside stone.
                p.stone
            } else if y == 6 && x.rem_euclid(8) == 1 && z.rem_euclid(8) == 1 {
                p.lantern
            } else if y == 7 && (3..=4).contains(&x) && (3..=4).contains(&z) {
                p.stone
            } else {
                p.air
            }
        }
        _ => unreachable!("unknown scenario {scenario}"),
    }
}

fn build_region(seed: u64, scenario: &str, p: Palette) -> [[Chunk; 3]; 3] {
    std::array::from_fn(|dzi| {
        std::array::from_fn(|dxi| {
            let (cx, cz) = (dxi as i32 - 1, dzi as i32 - 1);
            let mut chunk = Chunk::empty(cx, cz);
            // Deterministic patterned light over the sections the mesher reads
            // (target section and the ones above/below it).
            for si in 3..=5usize {
                let mut light = Box::new([0u8; 4096]);
                for (i, cell) in light.iter_mut().enumerate() {
                    let sky = ((i * 7 + si * 3) % 16) as u8;
                    let blk = ((i * 5 + si) % 16) as u8;
                    *cell = (sky << 4) | blk;
                }
                std::sync::Arc::make_mut(&mut chunk.sections[si]).light = Light::full(&light);
            }
            for lz in 0..16 {
                for lx in 0..16 {
                    let (wx, wz) = (cx * 16 + lx, cz * 16 + lz);
                    for wy in -2..18 {
                        let id = block(seed, scenario, p, wx, wy, wz);
                        if id != p.air {
                            chunk.set(lx, wy, wz, id);
                        }
                    }
                }
            }
            chunk
        })
    })
}

fn fnv(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

fn hash_mesh(mesh: &SectionMesh) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mix = |h: &mut u64, v: u64| fnv(h, &v.to_le_bytes());
    mix(&mut h, mesh.solid.len() as u64);
    fnv(&mut h, bytemuck::cast_slice::<_, u8>(&mesh.solid));
    mix(&mut h, mesh.translucent.len() as u64);
    fnv(&mut h, bytemuck::cast_slice::<_, u8>(&mesh.translucent));
    mix(&mut h, mesh.packed.len() as u64);
    fnv(&mut h, bytemuck::cast_slice::<_, u8>(&mesh.packed));
    mix(&mut h, mesh.solid_sources.len() as u64);
    fnv(&mut h, bytemuck::cast_slice::<_, u8>(&mesh.solid_sources));
    fnv(
        &mut h,
        bytemuck::cast_slice::<_, u8>(&mesh.translucent_sources),
    );
    fnv(&mut h, bytemuck::cast_slice::<_, u8>(&mesh.solid_looks));
    fnv(
        &mut h,
        bytemuck::cast_slice::<_, u8>(&mesh.translucent_looks),
    );
    mix(&mut h, mesh.visibility);
    for (pos, id) in &mesh.block_entities {
        for c in pos {
            mix(&mut h, *c as u64);
        }
        mix(&mut h, u64::from(*id));
    }
    for (pos, id) in &mesh.lights {
        for c in pos {
            mix(&mut h, *c as u64);
        }
        mix(&mut h, u64::from(*id));
    }
    match mesh.bounds {
        Some([lo, hi]) => {
            for v in [lo, hi] {
                for c in [v.x, v.y, v.z] {
                    mix(&mut h, c.to_bits() as u64);
                }
            }
        }
        None => mix(&mut h, u64::MAX),
    }
    h
}

fn median_ns(mut v: Vec<Duration>) -> u64 {
    v.sort();
    v[v.len() / 2].as_nanos() as u64
}

struct Row {
    name: String,
    mesh_ns: u64,
    sort_ns: u64,
    solid: usize,
    translucent: usize,
    packed: usize,
    hash: u64,
}

fn run(opts: &Opts) -> Result<(u64, Vec<Row>), String> {
    let root = resources(opts).map_err(|e| e.to_string())?;
    if !root.join("assets").exists() {
        return Err(format!(
            "vanilla resources not found at {} (pass --resources or set HORIZON_MESH_TEST_RESOURCES)",
            root.display()
        ));
    }
    let assets = Assets::load(&root).map_err(|e| e.to_string())?;
    let render: RenderAssets = assets
        .reload(&ResourceRoot::directory(root.clone()))
        .map_err(|e| e.to_string())?;
    let facts = BlockFacts::load(&root, &assets.registry).map_err(|e| e.to_string())?;
    let visibility = models::load_visibility(&root, &assets.registry).map_err(|e| e.to_string())?;
    let tables = MeshTables::new(&assets, &render, &facts, visibility.clone(), None)
        .map_err(|e| e.to_string())?;
    let biomes = Biomes::load(&ResourceRoot::directory(root.clone())).map_err(|e| e.to_string())?;
    // The renderer reads the compact layout in the game, so `sort_solid`
    // builds it on the workers: match that here.
    horizon_client_render::mesher::packed::pack_quads(true);
    horizon_client_render::mesher::narrow::narrow_quads(true);
    let palette = palette(&assets)?;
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
        visibility,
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
    let mut overall = 0xcbf2_9ce4_8422_2325u64;
    let mut rows = Vec::new();
    for &name in SCENARIOS {
        if opts.only.as_deref().is_some_and(|only| only != name) {
            continue;
        }
        let chunks = build_region(opts.seed, name, palette);
        let region: [[Option<&Chunk>; 3]; 3] =
            std::array::from_fn(|dz| std::array::from_fn(|dx| Some(&chunks[dz][dx])));
        let mut mesh = SectionMesh::default();
        // Warmup repeat: establishes the expected hash, untimed.
        mesh = mesher.mesh_reusing(&region, SY, mesh, &mut scratch);
        mesh.sort_solid();
        let expected = hash_mesh(&mesh);
        let (mut solid, mut translucent, mut packed) =
            (mesh.solid.len(), mesh.translucent.len(), mesh.packed.len());
        let mut mesh_times = Vec::new();
        let mut sort_times = Vec::new();
        for rep in 0..opts.repeats {
            let t = Instant::now();
            mesh = mesher.mesh_reusing(&region, SY, mesh, &mut scratch);
            mesh_times.push(t.elapsed());
            let t = Instant::now();
            mesh.sort_solid();
            sort_times.push(t.elapsed());
            solid = mesh.solid.len();
            translucent = mesh.translucent.len();
            packed = mesh.packed.len();
            let got = hash_mesh(&mesh);
            if got != expected {
                return Err(format!(
                    "scenario {name} repeat {rep}: output hash {got:#018x} != warmup {expected:#018x}"
                ));
            }
        }
        fnv(&mut overall, &expected.to_le_bytes());
        rows.push(Row {
            name: name.to_string(),
            mesh_ns: median_ns(mesh_times),
            sort_ns: median_ns(sort_times),
            solid,
            translucent,
            packed,
            hash: expected,
        });
    }
    if rows.is_empty() {
        return Err(format!("no scenario matched --only {:?}", opts.only));
    }
    Ok((overall, rows))
}

fn main() -> ExitCode {
    let opts = match parse_opts() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("meshing_bench: {e}");
            return ExitCode::from(2);
        }
    };
    let (overall, rows) = match run(&opts) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("meshing_bench: {e}");
            return ExitCode::from(2);
        }
    };
    // A sum of per-phase/scenario medians, not a median of per-repeat totals:
    // labelled as such everywhere it is printed.
    let sum_of_medians: u64 = rows.iter().map(|r| r.mesh_ns + r.sort_ns).sum();
    if opts.json {
        let scenarios: Vec<serde_json::Value> = rows
            .iter()
            .map(|r| {
                serde_json::json!({
                    "name": r.name,
                    "mesh_ns_median": r.mesh_ns,
                    "sort_ns_median": r.sort_ns,
                    "sum_of_medians_ns": r.mesh_ns + r.sort_ns,
                    "solid_vertices": r.solid,
                    "translucent_vertices": r.translucent,
                    "packed_records": r.packed,
                    "hash": format!("{:016x}", r.hash),
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::json!({
                "bench": "meshing_bench",
                "seed": format!("{:016x}", opts.seed),
                "small": opts.small,
                "repeats": opts.repeats,
                "sy": SY,
                "hash": format!("{:016x}", overall),
                "sum_of_medians_ns": sum_of_medians,
                "scenarios": scenarios,
            })
        );
    } else {
        println!(
            "meshing_bench seed={:016x} small={} repeats={}",
            opts.seed, opts.small, opts.repeats
        );
        println!(
            "| scenario | mesh us | sort us | sum of medians us | solid vtx | trans vtx | packed | hash |"
        );
        println!("|---|---:|---:|---:|---:|---:|---:|---|");
        for r in &rows {
            println!(
                "| {} | {:.1} | {:.1} | {:.1} | {} | {} | {} | {:016x} |",
                r.name,
                r.mesh_ns as f64 / 1e3,
                r.sort_ns as f64 / 1e3,
                (r.mesh_ns + r.sort_ns) as f64 / 1e3,
                r.solid,
                r.translucent,
                r.packed,
                r.hash,
            );
        }
        println!(
            "sum of medians {:.1} us, overall hash {:016x}",
            sum_of_medians as f64 / 1e3,
            overall
        );
    }
    ExitCode::SUCCESS
}
