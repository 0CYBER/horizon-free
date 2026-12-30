//! Deterministic in-process bench for the client-startup load path.
//!
//! Times the three load phases the real client performs before the title
//! screen can draw, against a fixed prepared 26.3 resource root used
//! exactly as-is (no filtering, trimming or generation of inputs):
//!
//! 1. `Assets::load` — block registry (`facts.json`), block tags, heightmap
//!    properties and the fluid-flow tag set.
//! 2. `BlockFacts::load` — `gameplay-facts.json` + `block-behaviours.json`
//!    projections (per-state gameplay facts, sign texts, XP drops).
//! 3. `Behaviours::load` — the resolved behaviour tables (state table,
//!    tags, fluid definitions, shapes).
//!
//! No RNG and no wall-clock-dependent selection: every run over the same
//! resource root loads the same bytes through the same code path. Each
//! repeat hashes the resulting state (registry name + ordered properties
//! per state id, per-state block facts, behaviour block assignments and
//! flags, plus the public counts) with a fixed-seed FNV-1a hasher, so the
//! digest is identical across processes and builds that produce the same
//! tables — unlike `DefaultHasher`, whose keys are per-process random.
//! The process exits non-zero when repeat hashes differ.
//!
//! Not included headless: font loading (`Font::load` needs the baked
//! sprite atlas from `RenderAssets`, a GPU-atlas phase downstream of
//! `Assets::load`) and language loading (`Language::load` needs the
//! client's assembled pack `ResourceSource` stack, not the prepared root
//! alone). Both are downstream of the phases timed here.
//!
//! Usage: `startup_bench ROOT [--repeat N] [--json]`
//! (`ROOT` is the prepared resource dir, e.g. `.local/horizon-client/26.3`;
//! `--repeat` defaults to 2.) Phase times are the load calls only; the
//! hash pass is not timed into them. `total_ms` is the sum of the phases.
extern crate horizon_client_lib as horizon_client;

use horizon_client::{assets::Assets, blocks::BlockFacts};
use horizon_world::level::Behaviours;
use horizon_world::registry::BlockStateId;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::Instant;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Fixed-seed FNV-1a hasher: identical digests in every process.
#[derive(Clone)]
struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    fn digest(&self) -> u64 {
        self.0
    }
}

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        let mut hash = self.0;
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.0 = hash;
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Counts {
    registry_states: usize,
    behaviours_blocks: usize,
    blockfacts_states: usize,
    woods: usize,
    sign_texts: usize,
    experience: usize,
    behaviours_states: usize,
    fluid_flow_blocks: usize,
}

impl Counts {
    fn json(&self) -> String {
        format!(
            "{{\"registry_states\":{},\"behaviours_blocks\":{},\
             \"blockfacts_states\":{},\"woods\":{},\"sign_texts\":{},\
             \"experience\":{},\"behaviours_states\":{},\"fluid_flow_blocks\":{}}}",
            self.registry_states,
            self.behaviours_blocks,
            self.blockfacts_states,
            self.woods,
            self.sign_texts,
            self.experience,
            self.behaviours_states,
            self.fluid_flow_blocks,
        )
    }
}

struct Repeat {
    assets_ms: f64,
    blockfacts_ms: f64,
    behaviours_ms: f64,
    total_ms: f64,
    hash: String,
    counts: Counts,
    rss_kib: Option<u64>,
}

fn resident_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// Hash everything the three loads produced that is publicly reachable.
/// Iteration is in registry order over indexed state ids; the three
/// `HashMap`s in `BlockFacts` are hashed in sorted-key order so the digest
/// does not depend on hash-map iteration order.
fn hash_state(assets: &Assets, facts: &BlockFacts, behaviours: &Behaviours) -> (String, Counts) {
    let registry = &assets.registry;
    let mut h = Fnv::new();

    // Assets: material states and the fluid-flow tag set (BTreeSet: ordered).
    for state in &assets.material_states {
        state.0.hash(&mut h);
    }
    assets.blocks_fluid_flow.len().hash(&mut h);
    for name in &assets.blocks_fluid_flow {
        name.hash(&mut h);
    }

    // Registry: name + ordered properties per state id.
    registry.len().hash(&mut h);
    for id in 0..registry.len() {
        let state = registry
            .state(BlockStateId(id as u32))
            .expect("registry state in range");
        state.name.hash(&mut h);
        state.properties.len().hash(&mut h);
        for (key, value) in state.properties.iter() {
            key.hash(&mut h);
            value.hash(&mut h);
        }
    }

    // BlockFacts: header counts, sorted maps, then every per-state fact.
    facts.states.len().hash(&mut h);
    facts.air.0.hash(&mut h);
    let mut woods: Vec<(&str, &str)> = facts
        .woods
        .iter()
        .map(|(k, v)| (k.as_ref(), v.as_ref()))
        .collect();
    woods.sort_unstable();
    woods.len().hash(&mut h);
    for (k, v) in &woods {
        k.hash(&mut h);
        v.hash(&mut h);
    }
    let mut sign_texts: Vec<(&str, u8, bool)> = facts
        .sign_texts
        .iter()
        .map(|(k, v)| (k.as_ref(), v.color, v.glowing))
        .collect();
    sign_texts.sort_unstable();
    sign_texts.len().hash(&mut h);
    for (k, color, glowing) in &sign_texts {
        k.hash(&mut h);
        color.hash(&mut h);
        glowing.hash(&mut h);
    }
    let mut experience: Vec<(&str, String)> = facts
        .experience
        .iter()
        .map(|(k, v)| (k.as_ref(), format!("{v:?}")))
        .collect();
    experience.sort_unstable();
    experience.len().hash(&mut h);
    for (k, v) in &experience {
        k.hash(&mut h);
        v.hash(&mut h);
    }
    for s in &facts.states {
        s.name.hash(&mut h);
        s.emission.hash(&mut h);
        s.dynamic_light.hash(&mut h);
        s.dampening.hash(&mut h);
        s.skylight_down.hash(&mut h);
        s.shape_occlusion.hash(&mut h);
        s.can_occlude.hash(&mut h);
        s.solid_render.hash(&mut h);
        s.hardness.to_bits().hash(&mut h);
        s.requires_tool.hash(&mut h);
        s.replaceable.hash(&mut h);
        s.random_ticks.hash(&mut h);
        s.block_entity.hash(&mut h);
        format!("{:?}", s.render_shape).hash(&mut h);
        s.destroy_overlay.hash(&mut h);
        s.full_collision.hash(&mut h);
        s.friction.to_bits().hash(&mut h);
        s.explosion_resistance.to_bits().hash(&mut h);
        s.item.hash(&mut h);
        s.pick_item.hash(&mut h);
        s.sounds.volume.to_bits().hash(&mut h);
        s.sounds.pitch.to_bits().hash(&mut h);
        s.sounds.break_sound.hash(&mut h);
        s.sounds.step.hash(&mut h);
        s.sounds.place.hash(&mut h);
        s.sounds.hit.hash(&mut h);
        s.sounds.fall.hash(&mut h);
        format!("{:?}", s.fluid).hash(&mut h);
        s.fluid_level.hash(&mut h);
        s.fluid_falling.hash(&mut h);
        s.waterlogged.hash(&mut h);
        s.random_offset.hash(&mut h);
        s.outline_offset.hash(&mut h);
        s.legacy_solid.hash(&mut h);
        s.sturdy_full.hash(&mut h);
        s.classes.len().hash(&mut h);
        for class in s.classes.iter() {
            class.hash(&mut h);
        }
        s.outline.len().hash(&mut h);
        for b in s.outline.iter() {
            for v in b {
                v.to_bits().hash(&mut h);
            }
        }
        s.outline_edges.len().hash(&mut h);
        for b in s.outline_edges.iter() {
            for v in b {
                v.to_bits().hash(&mut h);
            }
        }
        s.map_color.hash(&mut h);
    }

    // Behaviours: table sizes, per-state block assignment (via the table
    // name, block id, air/solid/replaceable/ticking flags and fluid kind).
    behaviours.table.state_count().hash(&mut h);
    behaviours.table.block_count().hash(&mut h);
    for id in 0..behaviours.table.state_count() {
        let state = BlockStateId(id as u32);
        behaviours.table.block(state).0.hash(&mut h);
        behaviours.table.name(state).hash(&mut h);
        behaviours.is_air(state).hash(&mut h);
        behaviours.is_solid(state).hash(&mut h);
        behaviours.is_replaceable(state).hash(&mut h);
        behaviours.is_randomly_ticking(state).hash(&mut h);
        format!("{:?}", behaviours.fluid_kind(state)).hash(&mut h);
    }
    for block in 0..behaviours.table.block_count() {
        let info = behaviours
            .table
            .info(horizon_world::level::BlockId(block as u16));
        info.name.hash(&mut h);
        info.base.0.hash(&mut h);
        info.count.hash(&mut h);
        info.default.0.hash(&mut h);
    }

    let counts = Counts {
        registry_states: registry.len(),
        behaviours_blocks: behaviours.table.block_count(),
        blockfacts_states: facts.states.len(),
        woods: facts.woods.len(),
        sign_texts: facts.sign_texts.len(),
        experience: facts.experience.len(),
        behaviours_states: behaviours.table.state_count(),
        fluid_flow_blocks: assets.blocks_fluid_flow.len(),
    };
    (format!("{:016x}", h.digest()), counts)
}

fn run_once(root: &Path) -> Result<Repeat> {
    let started = Instant::now();
    let assets = Assets::load(root)?;
    let assets_ms = started.elapsed().as_secs_f64() * 1000.0;

    let started = Instant::now();
    let facts = BlockFacts::load(root, &assets.registry)?;
    let blockfacts_ms = started.elapsed().as_secs_f64() * 1000.0;

    let started = Instant::now();
    let behaviours = Behaviours::load(&assets.registry, root)?;
    let behaviours_ms = started.elapsed().as_secs_f64() * 1000.0;

    let (hash, counts) = hash_state(&assets, &facts, &behaviours);
    std::hint::black_box((&assets, &facts, &behaviours, &hash));

    Ok(Repeat {
        assets_ms,
        blockfacts_ms,
        behaviours_ms,
        total_ms: assets_ms + blockfacts_ms + behaviours_ms,
        hash,
        counts,
        rss_kib: resident_kib(),
    })
}

fn main() -> Result<()> {
    let mut root: Option<String> = None;
    let mut repeat = 2usize;
    let mut json = false;
    let mut args = std::env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--repeat" => {
                let value = args.next().ok_or("--repeat needs a value")?;
                repeat = value.parse().map_err(|_| "--repeat needs a number")?;
            }
            _ if arg.starts_with("--repeat=") => {
                repeat = arg["--repeat=".len()..]
                    .parse()
                    .map_err(|_| "--repeat needs a number")?;
            }
            _ if arg.starts_with("--") => {
                return Err(format!("unknown flag {arg}").into());
            }
            _ => {
                if root.is_some() {
                    return Err("unexpected extra argument".into());
                }
                root = Some(arg);
            }
        }
    }
    let root = root.ok_or("usage: startup_bench ROOT [--repeat N] [--json]")?;
    if repeat == 0 {
        return Err("--repeat must be positive".into());
    }
    let root = Path::new(&root);

    let mut repeats = Vec::with_capacity(repeat);
    for _ in 0..repeat {
        repeats.push(run_once(root)?);
    }
    let consistent = repeats
        .windows(2)
        .all(|w| w[0].hash == w[1].hash && w[0].counts == w[1].counts);

    if json {
        let first = &repeats[0];
        let hashes: Vec<&str> = repeats.iter().map(|r| r.hash.as_str()).collect();
        let repeat_objs: Vec<String> = repeats
            .iter()
            .map(|r| {
                format!(
                    "{{\"assets_ms\":{:.3},\"blockfacts_ms\":{:.3},\
                     \"behaviours_ms\":{:.3},\"total_ms\":{:.3},\"hash\":\"{}\",\
                     \"counts\":{}}}",
                    r.assets_ms,
                    r.blockfacts_ms,
                    r.behaviours_ms,
                    r.total_ms,
                    r.hash,
                    r.counts.json()
                )
            })
            .collect();
        println!(
            "{{\"assets_ms\":{:.3},\"blockfacts_ms\":{:.3},\"behaviours_ms\":{:.3},\
             \"total_ms\":{:.3},\"hash\":\"{}\",\"hashes\":{},\"repeat_hashes\":{},\
             \"counts\":{},\"phases\":{{\"assets_ms\":{:.3},\"blockfacts_ms\":{:.3},\
             \"behaviours_ms\":{:.3}}},\"repeats\":[{}],\"repeat\":{},\"consistent\":{}}}",
            first.assets_ms,
            first.blockfacts_ms,
            first.behaviours_ms,
            first.total_ms,
            first.hash,
            serde_json::to_string(&hashes).expect("hash list"),
            serde_json::to_string(&hashes).expect("hash list"),
            first.counts.json(),
            first.assets_ms,
            first.blockfacts_ms,
            first.behaviours_ms,
            repeat_objs.join(","),
            repeat,
            consistent,
        );
    } else {
        for (i, r) in repeats.iter().enumerate() {
            println!("repeat={}", i + 1);
            println!("assets_ms={:.3}", r.assets_ms);
            println!("blockfacts_ms={:.3}", r.blockfacts_ms);
            println!("behaviours_ms={:.3}", r.behaviours_ms);
            println!("total_ms={:.3}", r.total_ms);
            println!("hash={}", r.hash);
            println!("registry_states={}", r.counts.registry_states);
            println!("behaviours_blocks={}", r.counts.behaviours_blocks);
            println!("blockfacts_states={}", r.counts.blockfacts_states);
            println!("woods={}", r.counts.woods);
            println!("sign_texts={}", r.counts.sign_texts);
            println!("experience={}", r.counts.experience);
            println!("behaviours_states={}", r.counts.behaviours_states);
            println!("fluid_flow_blocks={}", r.counts.fluid_flow_blocks);
            if let Some(rss) = r.rss_kib {
                println!("post_rss_kib={rss}");
            }
        }
        println!("consistent={consistent}");
    }

    if !consistent {
        eprintln!("startup_bench: repeat hashes differ");
        std::process::exit(1);
    }
    Ok(())
}
