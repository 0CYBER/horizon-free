//! Fills the far terrain around a point headless, as a single-player world does (generator
//! sampling, far trees and structures, tile meshing), and reports the time to fill, the CPU of
//! each kind of thread, peak memory and a digest of every drawn tile's mesh: the oracle that a
//! change to far terrain keeps its meshes byte for byte.
//!
//!     cargo run --release -p horizon-client-lib --example far_terrain_bench -- \
//!         .local/horizon-client/26.4.1 [--seed 1234] [--view 24] [--far 128]
//!
//! Linux only (`/proc`). Nothing is drawn.
extern crate horizon_client_lib as horizon_client;
#[path = "../src/test_resources.rs"]
mod test_resources;
use horizon_client::{
    assets::Assets,
    biome::Biomes,
    blocks::BlockFacts,
    fast_hash::FxHashSet,
    light::LightTables,
    lod::Lod,
    mesher::{MeshTables, packed},
    models,
    streaming::WorkerContext,
    vanillagen::{TerrainResources, VanillaTerrain},
};
use horizon_world::native_load_context::DataLoadOrigin;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

/// The game's allocator, so allocations cost here what they cost there.
#[global_allocator]
static ALLOCATOR: horizon_threads::GameAllocator = horizon_threads::GAME_ALLOCATOR;

type Error = Box<dyn std::error::Error>;

fn flag<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> T {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1)?.parse().ok())
        .unwrap_or(default)
}

/// CPU seconds of each live thread but the main one, summed by name. Linux counts in 1/100 s.
fn thread_seconds() -> BTreeMap<String, f64> {
    let mut by_name = BTreeMap::new();
    let main_task = std::process::id().to_string();
    for task in std::fs::read_dir("/proc/self/task")
        .into_iter()
        .flatten()
        .flatten()
    {
        if task.file_name().to_str() == Some(main_task.as_str()) {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(task.path().join("stat")) else {
            continue;
        };
        let Some((head, tail)) = stat.rsplit_once(')') else {
            continue;
        };
        let name = head.split_once('(').map_or("", |(_, name)| name);
        let fields: Vec<&str> = tail.split_whitespace().collect();
        let ticks = |i: usize| fields.get(i).and_then(|v| v.parse::<u64>().ok());
        let (Some(user), Some(system)) = (ticks(11), ticks(12)) else {
            continue;
        };
        *by_name.entry(name.to_string()).or_insert(0.0) += (user + system) as f64 / 100.0;
    }
    by_name
}

fn status_mib(key: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find_map(|line| {
            line.strip_prefix(key)?
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        })
        .unwrap_or(0)
        / 1024
}

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().collect();
    let root = PathBuf::from(args.get(1).ok_or("usage: far_terrain_bench <resources>")?);
    let seed: i64 = flag(&args, "--seed", 1234);
    let view: i32 = flag(&args, "--view", 24);
    let far: u32 = flag(&args, "--far", 128);
    // SAFETY: set before any other thread starts.
    unsafe { std::env::set_var("HORIZON_LOD_MESH_DIGEST", "1") };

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
        render,
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
    });
    let item_data = test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad)?;
    let terrain = Arc::new(VanillaTerrain::new(
        TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: &assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        },
        seed,
    )?);
    packed::pack_quads(true);
    let loaded_rss = status_mib("VmRSS:");

    let covered: FxHashSet<(i32, i32)> = (-view..=view)
        .flat_map(|x| (-view..=view).map(move |z| (x, z)))
        .filter(|&(x, z)| horizon_client::streaming::in_view_distance((0, 0), view, x, z))
        .collect();
    let before = thread_seconds();
    let started = Instant::now();
    let mut lod = Lod::new(terrain, context);
    let mut covered = Some(covered);
    let mut last_change = (Instant::now(), Duration::ZERO);
    let mut seen = (0, 0, 0);
    let mut meshes = 0usize;
    let mut bytes = 0usize;
    // Done once nothing has arrived for a while with every planned tile sampled.
    loop {
        for (_, mesh) in lod.update([8.0, 120.0, 8.0], view, far, covered.take(), None) {
            meshes += 1;
            bytes += size_of_val(mesh.solid.as_slice())
                + size_of_val(mesh.translucent.as_slice())
                + size_of_val(mesh.packed.as_slice());
        }
        lod.removed();
        lod.take_cutout();
        let counters = lod.counters();
        let now = (counters.tile_samples, counters.detail_chunks, meshes as u64);
        if now != seen {
            seen = now;
            last_change = (Instant::now(), started.elapsed());
        }
        let (desired, sampled) = lod.progress();
        let settled = desired == sampled && !lod.sampling() && !lod.has_pending_removals();
        if last_change.0.elapsed() > Duration::from_secs(if settled { 5 } else { 60 }) {
            if !settled {
                return Err(format!("stuck at {sampled} of {desired} tiles").into());
            }
            break;
        }
        if started.elapsed() > Duration::from_secs(1200) {
            return Err("not filled in 20 minutes".into());
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    let after = thread_seconds();
    let counters = lod.counters();
    let (digest, tiles) = lod.mesh_digest().unwrap_or_default();
    println!(
        "filled in {:.1} s: {tiles} tiles, {} sampled, {} detail chunks, {meshes} meshes, {} MB of meshes",
        last_change.1.as_secs_f64(),
        counters.tile_samples,
        counters.detail_chunks,
        bytes / 1_000_000,
    );
    let mut total = 0.0;
    for (name, seconds) in &after {
        let spent = seconds - before.get(name).copied().unwrap_or(0.0);
        total += spent;
        if spent >= 0.05 {
            println!("cpu {spent:8.2} s  {name}");
        }
    }
    println!("cpu {total:8.2} s  total but the loop");
    println!(
        "rss MiB: loaded {loaded_rss}, peak {}, end {}",
        status_mib("VmHWM:"),
        status_mib("VmRSS:")
    );
    println!("digest {digest:016x}");
    Ok(())
}
