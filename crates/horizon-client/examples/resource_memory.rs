//! Resident memory of each resource loader, in the game's start order: what a
//! larger registry (content mods, docs/modpacks.md) costs, loader by loader.
//!
//! resource_memory RESOURCES [GAME_DIR]
//!
//! RESOURCES is a prepared root or a content-mod root (`.horizon-cache/mod-content`).
//! Supply an isolated GAME_DIR to enable the game's snapshots, skip the
//! standalone registry load, and measure lookup and overlapping item/recipe
//! generations. Reuse that directory for a warm run.
//! Prints, after each step, the live heap (a counting allocator: what the
//! step keeps), the heap's peak during the step (what it parsed on the way)
//! and the process RSS (what the allocator holds on to). On macOS it ends
//! with `footprint`'s physical footprint, the number the OS charges: RSS also
//! counts freed pages the allocator marked reusable.
extern crate horizon_client_lib as horizon_client;
#[path = "../src/test_resources.rs"]
mod test_resources;
use horizon_client::{
    assets::Assets, biome::Biomes, blocks::BlockFacts, collisions, crafting::Recipes, items::Items,
    light::LightTables, mesher::MeshTables, models, motion::MotionResources,
    vanillagen::VanillaTerrain,
};
use horizon_world::loot::PackOverlay;
use horizon_world::native_load_context::DataLoadOrigin;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};
use std::{path::PathBuf, process::Command};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
// SAFETY: forwards to the system allocator, only counting sizes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
            PEAK.fetch_max(now, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Relaxed);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, new) };
        if !p.is_null() {
            if new >= layout.size() {
                let now = LIVE.fetch_add(new - layout.size(), Relaxed) + new - layout.size();
                PEAK.fetch_max(now, Relaxed);
            } else {
                LIVE.fetch_sub(layout.size() - new, Relaxed);
            }
        }
        p
    }
}
#[global_allocator]
static ALLOC: Counting = Counting;
const MB: f64 = 1048576.0;

fn rss_mb() -> f64 {
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok();
    out.and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map_or(0.0, |kb| kb / 1024.0)
}

fn main() -> Result<()> {
    let root = PathBuf::from(
        std::env::args()
            .nth(1)
            .ok_or("usage: resource_memory RESOURCES [GAME_DIR]")?,
    );
    println!(
        "{:<24} {:>8} {:>8} {:>10} {:>8}",
        "step", "live MB", "+live", "step peak", "RSS MB"
    );
    let game_dir = std::env::args_os().nth(2).map(PathBuf::from);
    if let Some(dir) = &game_dir {
        let cache = dir.join(".horizon-cache");
        horizon_client::lan::recipe_snapshot::set_cache_dir(cache.clone());
        horizon_world::level::Behaviours::set_cache_dir(cache);
    }
    let started = std::time::Instant::now();
    let mut last = 0usize;
    let mut step = |name: &str| {
        let live = LIVE.load(Relaxed);
        let peak = PEAK.swap(live, Relaxed);
        println!(
            "{name:<24} {:>8.2} {:>+8.2} {:>10.0} {:>8.2}",
            live as f64 / MB,
            (live as f64 - last as f64) / MB,
            peak as f64 / MB,
            rss_mb()
        );
        last = live;
    };
    step("start");
    if game_dir.is_none() {
        let registry = horizon_world::level::data::load_registry(&root)?;
        step("registry alone");
        drop(registry);
        step("registry dropped");
    }
    let assets = Assets::load(&root)?;
    let render = assets.reload(&horizon_assets::resource_source::ResourceRoot::directory(
        root.to_path_buf(),
    ))?;
    step("assets");
    println!(
        "  sprites: {} layers of {}px, {:.0} MB of pixels",
        render.texture_layers,
        render.sprite_size,
        render.pixels.len() as f64 / MB
    );
    // The game decodes gameplay facts once for both tables (BlockFacts::load_pair).
    let (facts, behaviours) =
        if let Some(facts) = BlockFacts::load_snapshot(&root, &assets.registry) {
            (
                facts,
                horizon_world::level::Behaviours::load(&assets.registry, &root)?,
            )
        } else {
            let stamps = game_dir
                .as_ref()
                .and_then(|_| horizon_world::level::data::snapshots::source_stamps(&root).ok());
            let pair = BlockFacts::load_pair(&root, &assets.registry)?;
            if let Some(stamps) = stamps {
                pair.0.store_snapshot(&root, &assets.registry, &stamps);
            }
            pair
        };
    step("block facts+behaviours");
    let item_data = test_resources::item_data(&root, DataLoadOrigin::ClientPreload)?;
    step("defaults");
    let items = Items::load(
        &root,
        &assets.registry,
        &facts,
        &PackOverlay::NONE,
        item_data.defaults(),
    )?;
    step("items");
    let sources = horizon_client::crafting::ResolvedSources::load(
        &root,
        &PackOverlay::NONE,
        &test_resources::server_load(),
    )?;
    step("recipe sources");
    let recipes = Recipes::from_resolved(&root, &items, &PackOverlay::NONE, &sources)?;
    drop(sources);
    step("recipes");
    let biomes = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
        root.to_path_buf(),
    ))?;
    step("biomes");
    let light = LightTables::load(&root, &assets.registry, &facts)?;
    step("light tables");
    let tables = MeshTables::new(
        &assets,
        &render,
        &facts,
        models::load_visibility(&root, &assets.registry)?,
        None,
    )?;
    step("mesh tables");
    let collision = collisions::load(&root, &assets.registry)?;
    step("collision");
    let motion = MotionResources::load_with_facts(&root, &assets, &facts)?;
    step("motion");
    let terrain = VanillaTerrain::new(
        horizon_client::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: &assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        },
        1234,
    )?;
    let elapsed = started.elapsed();
    step("worldgen");
    println!(
        "load_ms={} ingredient={} recipe={} snapshot={} item={}",
        elapsed.as_millis(),
        size_of::<horizon_client::crafting::Ingredient>(),
        size_of::<horizon_client::crafting::Recipe>(),
        size_of::<horizon_client::crafting::RecipeSnapshot>(),
        size_of::<horizon_client::items::ItemInfo>()
    );
    memory("steady");
    if game_dir.is_some() {
        let context = test_resources::server_loop_context();
        let candidates: Vec<_> = recipes
            .by_type
            .values()
            .flat_map(|entries| entries.iter())
            .flat_map(|entry| &entry.ingredients)
            .filter_map(|ingredient| {
                Some((
                    ingredient,
                    horizon_client::items::ItemStack::new(ingredient.order.first()?, 1),
                ))
            })
            .collect();
        let start = std::time::Instant::now();
        for _ in 0..200 {
            for (ingredient, stack) in &candidates {
                std::hint::black_box(ingredient.test_in(context, stack));
                std::hint::black_box(items.get(&stack.item));
            }
        }
        println!(
            "lookup_ns={} pairs={}",
            start.elapsed().as_nanos(),
            candidates.len() * 200
        );
        drop(candidates);
        step("before reload");
        let next = test_resources::item_data(&root, DataLoadOrigin::ClientPreload)?;
        let new_items = Items::load(
            &root,
            &assets.registry,
            &facts,
            &PackOverlay::NONE,
            next.defaults(),
        )?;
        let new_recipes = Recipes::load(
            &root,
            &new_items,
            &PackOverlay::NONE,
            &test_resources::server_load(),
        )?;
        step("items+recipes reload");
        memory("overlap");
        drop((new_recipes, new_items, next));
        step("after reload");
    }
    println!(
        "{} block states; live {:.0} MB, RSS {:.0} MB",
        facts.states.len(),
        LIVE.load(Relaxed) as f64 / MB,
        rss_mb()
    );
    if let Ok(out) = Command::new("footprint")
        .arg(std::process::id().to_string())
        .output()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text
            .lines()
            .filter(|l| l.contains("Footprint") || l.contains("phys_footprint"))
        {
            println!("  {}", line.trim());
        }
    }
    drop(recipes);
    step("drop recipes");
    drop(items);
    step("drop items");
    // Terrain still owns a reference to the defaults.
    drop(item_data);
    drop((
        terrain, behaviours, motion, collision, tables, light, biomes, facts, assets,
    ));
    // A cold run exists to leave a snapshot for the warm one: do not let the
    // process exit abandon its background write. Waiting here, after every
    // step has been measured, keeps the write off the steps' timings.
    BlockFacts::wait_for_snapshot_writes();
    Ok(())
}

fn memory(stage: &str) {
    for file in ["status", "smaps_rollup", "stat"] {
        if let Ok(data) = std::fs::read_to_string(format!("/proc/self/{file}")) {
            for line in data.lines() {
                if matches!(
                    line.split_whitespace().next(),
                    Some(
                        "VmHWM:"
                            | "RssAnon:"
                            | "RssFile:"
                            | "RssShmem:"
                            | "Private_Dirty:"
                            | "Rss:"
                            | "Anonymous:"
                    )
                ) {
                    println!("{stage} {line}");
                }
            }
            if file == "stat"
                && let Some((_, fields)) = data.rsplit_once(')')
            {
                let mut fields = fields.split_whitespace();
                if let (Some(minor), Some(major)) = (fields.nth(7), fields.nth(1)) {
                    println!("{stage} minor={minor} major={major}");
                }
            }
        }
    }
}
