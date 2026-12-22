// game-module-visibility: pub
// game-module-cfg: feature = "structures-reach-bench"
//! Deterministic microbenchmark fixture for the `structures_reach_bench`
//! example (`crates/horizon-client/examples/structures_reach_bench.rs`).
//!
//! Natural spawning asks which structures reach a position on every
//! attempt (`structures::reaches_in` via `mobs_at`), and the profiled
//! cost is the reach test itself: resolving a wanted reference's starts,
//! testing the start box and scanning every piece's placed box. Neither
//! `spawning_bench` (its `structures_at` is an empty stub) nor
//! `mob_tick_bench` (its fixture chunks carry no structure references)
//! exercises that test, so this harness drives `structures::reaching`
//! directly over a fixed fortress-like fixture: one chunk referring to
//! a 128-piece fortress, a bastion sharing its start chunk, an unwanted
//! mineshaft and a settled shipwreck, probed at a fixed position
//! sequence (in pieces, in inflated start-box margins, at the settled
//! hull, and far outside everything).
//!
//! The reach results are hashed in order. The hash is the outcome gate
//! for an optimisation of the test: it must match the unoptimised
//! build's exactly (pass the base run's hash as `--expect-hash`), while
//! the reported ns/iter and callgrind Ir on `--small` carry the win.

use super::structures::reaching;
use horizon_client::chunk::Chunk;
use horizon_core::{density::TerrainAdjustment, position::ChunkPos};
use horizon_world::worldgen::structure::{
    Mirror, Rotation, StructureTemplate,
    legacy::{TemplateHandler, TemplatePiece},
    processor::ProcessorList,
    start::{Piece, StructureDef, StructureKind, StructureStart},
};
use std::sync::Arc;

/// What one `structures_reach_bench` run measures.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub struct BenchConfig {
    /// Positions probed per repeat.
    pub iters: u64,
    /// Timed repeats; every repeat must hash identically.
    pub repeats: u32,
}

/// The outcome of [`run`]: the reach-results hash and the best
/// (minimum) nanoseconds per probed position over the repeats.
#[doc(hidden)]
pub struct BenchOutcome {
    pub hash: u64,
    pub ns_per_iter: f64,
}

fn mix(hash: &mut u64, value: u64) {
    *hash ^= value.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    *hash = hash.rotate_left(27).wrapping_mul(0x100_0000_01b3);
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

fn def(name: &str, terrain: TerrainAdjustment) -> StructureDef {
    StructureDef {
        name: name.into(),
        kind: StructureKind::Unsupported("bench".into()),
        biomes: Default::default(),
        step: 0,
        terrain,
        enhanced_terrain: None,
    }
}

fn piece(template: &Arc<StructureTemplate>, at: [i32; 3], type_name: &'static str) -> Piece {
    Piece::Legacy(Box::new(TemplatePiece::new(
        type_name,
        type_name,
        template.clone(),
        at,
        Rotation::None,
        Mirror::None,
        [0, 0, 0],
        Arc::new(ProcessorList::default()),
        true,
        Vec::new(),
        TemplateHandler::Plain,
    )))
}

/// The fixed fixture: (chunk under test, its starts by start chunk).
fn fixture() -> (Chunk, Vec<((i32, i32), Vec<Arc<StructureStart>>)>) {
    let home = ChunkPos::new(0, 0);
    // A fortress: 128 pieces on a 8x4x4 grid, terrain-inflated start box.
    let mut template = StructureTemplate::empty();
    template.size = [8, 8, 8];
    let template = Arc::new(template);
    let fortress_def = def("minecraft:fortress", TerrainAdjustment::BeardBox);
    let pieces: Vec<Piece> = (0..128)
        .map(|i| {
            piece(
                &template,
                [
                    -64 + (i % 8) * 16,
                    32 + (i / 8 % 4) * 16,
                    (i / 32) * 16,
                ],
                "minecraft:fortress",
            )
        })
        .collect();
    let fortress = Arc::new(StructureStart::new(0, &fortress_def, home, pieces));
    // A bastion sharing the fortress's start chunk, no inflation.
    let bastion_def = def("minecraft:bastion_remnant", TerrainAdjustment::None);
    let bastion_pieces: Vec<Piece> = (0..16)
        .map(|i| {
            piece(
                &template,
                [256 + (i % 4) * 16, 64 + (i / 4) * 8, 256],
                "minecraft:bastion_remnant",
            )
        })
        .collect();
    let bastion = Arc::new(StructureStart::new(1, &bastion_def, home, bastion_pieces));
    // A settled shipwreck whose hull sits below its made box (see the
    // reach test in structures.rs): its placed box moved off the made
    // union, so piece scans there may never be gated away.
    let mut wreck_template = StructureTemplate::empty();
    wreck_template.size = [9, 7, 13];
    let wreck_piece = TemplatePiece::new(
        "minecraft:shipwreck",
        "minecraft:shipwreck/with_mast",
        Arc::new(wreck_template),
        [100, 90, 200],
        Rotation::None,
        Mirror::None,
        [4, 0, 15],
        Arc::new(ProcessorList::default()),
        true,
        Vec::new(),
        TemplateHandler::Shipwreck { beached: false },
    );
    *wreck_piece.state.lock().unwrap() = Some(60);
    let shipwreck_def = def("minecraft:shipwreck", TerrainAdjustment::None);
    let shipwreck_home = ChunkPos::new(100 >> 4, 200 >> 4);
    let shipwreck = Arc::new(StructureStart::new(
        2,
        &shipwreck_def,
        shipwreck_home,
        vec![Piece::Legacy(Box::new(wreck_piece))],
    ));
    let mut chunk = Chunk::empty(home.x, home.z);
    chunk.structure_refs = vec![
        (Arc::from("minecraft:fortress"), (0, 0)),
        (Arc::from("minecraft:bastion_remnant"), (0, 0)),
        (Arc::from("minecraft:mineshaft"), (5, 5)),
        (Arc::from("minecraft:shipwreck"), (shipwreck_home.x, shipwreck_home.z)),
    ];
    let starts = vec![
        ((0, 0), vec![fortress, bastion]),
        ((shipwreck_home.x, shipwreck_home.z), vec![shipwreck]),
        ((5, 5), Vec::new()),
    ];
    (chunk, starts)
}

/// Fixed points inside each region the sequence must hit: a fortress
/// piece, its inflated margin, a bastion piece, the settled hull, the
/// box the hull settled out of, and far outside everything.
const FIXED: &[[i32; 3]] = &[
    [-64, 32, 0],
    [-64, 24, 0],
    [0, 50, 8],
    [256, 64, 256],
    [100, 60, 200],
    [100, 90, 200],
    [100, 80, 200],
    [-500, 200, -500],
];

fn positions(iters: u64) -> Vec<[i32; 3]> {
    let mut rng = Lcg(0x5eed_2026);
    (0..iters)
        .map(|i| match i % 32 {
            0 => FIXED[(i / 32) as usize % FIXED.len()],
            _ => [
                -80 + (rng.next() % 440) as i32,
                16 + (rng.next() % 110) as i32,
                -16 + (rng.next() % 280) as i32,
            ],
        })
        .collect()
}

/// Run the bench: probe the fixed position sequence `config.repeats`
/// times (the first repeat hashes the results; later repeats must hash
/// identically), timing each repeat and reporting the minimum.
#[doc(hidden)]
pub fn run(config: &BenchConfig) -> Result<BenchOutcome, String> {
    if config.iters == 0 || config.repeats == 0 {
        return Err("--iters and --repeats must be positive".into());
    }
    let (chunk, starts) = fixture();
    let starts_at = |x: i32, z: i32| {
        starts
            .iter()
            .find(|(key, _)| *key == (x, z))
            .map(|(_, found)| found.clone())
    };
    // The spawn pass's wanted set: a fortress, a structure overriding
    // this category (here the bastion), and the shipwreck so the
    // settling path is probed; the mineshaft is never wanted.
    let wanted = |id: &str| {
        id == "minecraft:fortress"
            || id == "minecraft:bastion_remnant"
            || id == "minecraft:shipwreck"
    };
    let probe = positions(config.iters);
    let mut expected: Option<u64> = None;
    let mut best_ns: Option<u128> = None;
    for _ in 0..config.repeats {
        let started = std::time::Instant::now();
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut hits: u64 = 0;
        for &pos in &probe {
            let found =
                reaching(&chunk, pos, &horizon_core::chunk_alias::LevelAlias::NONE, &wanted, &starts_at).expect("fixture starts resolve");
            hits += found.len() as u64;
            for reach in &found {
                mix(&mut hash, reach.name.len() as u64);
                mix(&mut hash, reach.in_box as u64);
                mix(&mut hash, reach.in_piece as u64);
            }
        }
        let ns = started.elapsed().as_nanos();
        mix(&mut hash, hits);
        match expected {
            None => expected = Some(hash),
            Some(want) if want == hash => {}
            Some(want) => {
                return Err(format!(
                    "repeats diverged: hash {hash:016x} != {want:016x}"
                ));
            }
        }
        best_ns = Some(best_ns.map_or(ns, |best: u128| best.min(ns)));
    }
    Ok(BenchOutcome {
        hash: expected.expect("at least one repeat"),
        ns_per_iter: best_ns.expect("at least one repeat") as f64 / config.iters as f64,
    })
}
