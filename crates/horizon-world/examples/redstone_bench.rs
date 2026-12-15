//! Deterministic in-process redstone benchmark over the real
//! `Behaviours` tick path (`tick_level_blocks` + `tick_block_entities`,
//! i.e. `ServerLevel.tick`'s scheduled ticks, block events and moving
//! pistons), with the same map-backed `LevelAccess` shape as the probe
//! fixtures. No redstone logic lives here: circuits are ordinary blocks
//! placed with `set_block`, inputs (levers, power blocks, an observer's
//! faced block) are toggled by `set_block` on a fixed-seed pattern, and
//! every tick runs the behaviours a server runs.
//!
//! Usage: `redstone_bench <prepared-resources> [--json] [--small]
//! [--seed N] [--cycles N] [--ticks-per-cycle N] [--repeats N]`
//! (`<prepared-resources>` may come from `HORIZON_TEST_RESOURCES`.)
//! `--small` shrinks cycles/repeats and the large network for callgrind.
//!
//! Each phase builds a fresh world per repeat, settles, then times the
//! input toggles and the level ticks separately. The end-state hash
//! (every cell plus comparator outputs) must agree across repeats; a
//! mismatch exits non-zero.
use horizon_core::{
    position::{BlockPos, ChunkPos},
    random::LegacyRandom,
};
use horizon_world::{
    chunk::BlockState,
    level::{Behaviours, LevelAccess, Ticks, data::load_registry, flags},
    registry::{BlockRegistry, BlockStateId},
};
use serde_json::{Value, json};
use std::{collections::HashMap, error::Error, time::Instant};

type BenchResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

/// Map-backed level, as in `examples/probe/redstone_catalog_fixture.rs`.
struct Cells {
    cells: HashMap<BlockPos, BlockStateId>,
    air: BlockStateId,
    random: LegacyRandom,
    time: i64,
    analog: HashMap<BlockPos, i32>,
}
impl horizon_world::level::BlockEntityNeighbors for Cells {}
impl LevelAccess for Cells {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.cells.get(&pos).copied().unwrap_or(self.air)
    }
    fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
        let old = if state == self.air {
            self.cells.remove(&pos)
        } else {
            self.cells.insert(pos, state)
        };
        Some(old.unwrap_or(self.air))
    }
    fn is_loaded(&self, _pos: BlockPos) -> bool {
        true
    }
    fn random(&mut self) -> &mut LegacyRandom {
        &mut self.random
    }
    fn game_time(&self) -> i64 {
        self.time
    }
    fn block_entity_analog_signal(
        &mut self,
        pos: BlockPos,
        _state: BlockStateId,
        _direction: horizon_core::geometry::Direction,
    ) -> i32 {
        self.analog.get(&pos).copied().unwrap_or(0)
    }
}

/// One block-state hash share, as in the redstone catalog fixture: a
/// wrapping sum, so map iteration order cannot change the result.
fn mix(x: i32, y: i32, z: i32, value: u64) -> u64 {
    let mut k = (x as i64 as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add((y as i64 as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F))
        .wrapping_add((z as i64 as u64).wrapping_mul(0x1656_67B1_9E37_79F9))
        .wrapping_add(value.wrapping_mul(0xD6E8_FEB8_6659_FD93));
    k = (k ^ (k >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    k = (k ^ (k >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    k ^ (k >> 31)
}

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Desired input state for one cycle: held for two cycles so repeater
/// delays (up to 4 ticks) and lamp/observer lag can play out, flipped
/// per input by the fixed seed.
fn desired(seed: u64, input: usize, cycle: u64) -> bool {
    splitmix(seed ^ ((cycle / 2) << 32) ^ (input as u64).wrapping_mul(0xA076_1D64_78BD_642F)) >> 63
        == 1
}

struct Ids {
    stone: BlockStateId,
    air: BlockStateId,
    wire: BlockStateId,
    lever_on: BlockStateId,
    lever_off: BlockStateId,
    lamp: BlockStateId,
    power_block: BlockStateId,
    piston: BlockStateId,
    sticky_piston: BlockStateId,
    observer_east: BlockStateId,
    observer_west: BlockStateId,
    repeater: [BlockStateId; 4],
    comparator_compare_west: BlockStateId,
    comparator_subtract_west: BlockStateId,
    comparator_south: BlockStateId,
}

fn id(registry: &BlockRegistry, name: &str, props: &[(&str, &str)]) -> BlockStateId {
    let state = BlockState {
        name: format!("minecraft:{name}"),
        properties: props
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    };
    registry
        .resolve(&state)
        .unwrap_or_else(|e| panic!("unknown state {name} {props:?}: {e}"))
}

impl Ids {
    fn load(registry: &BlockRegistry) -> Self {
        let lever = |powered: &str| {
            id(
                registry,
                "lever",
                &[("face", "floor"), ("facing", "north"), ("powered", powered)],
            )
        };
        let repeater = |delay: &str| {
            id(
                registry,
                "repeater",
                &[("delay", delay), ("facing", "west")],
            )
        };
        Self {
            stone: id(registry, "stone", &[]),
            air: registry.default_state("minecraft:air").unwrap(),
            wire: id(registry, "redstone_wire", &[]),
            lever_on: lever("true"),
            lever_off: lever("false"),
            lamp: id(registry, "redstone_lamp", &[]),
            power_block: id(registry, "redstone_block", &[]),
            piston: id(registry, "piston", &[("facing", "east")]),
            sticky_piston: id(registry, "sticky_piston", &[("facing", "east")]),
            observer_east: id(registry, "observer", &[("facing", "east")]),
            observer_west: id(registry, "observer", &[("facing", "west")]),
            repeater: [repeater("1"), repeater("2"), repeater("3"), repeater("4")],
            comparator_compare_west: id(
                registry,
                "comparator",
                &[("facing", "west"), ("mode", "compare")],
            ),
            comparator_subtract_west: id(
                registry,
                "comparator",
                &[("facing", "west"), ("mode", "subtract")],
            ),
            comparator_south: id(registry, "comparator", &[("facing", "south")]),
        }
    }
    fn lever_input(&self, pos: BlockPos) -> Input {
        Input {
            pos,
            on: self.lever_on,
            off: self.lever_off,
            current: false,
        }
    }
    fn block_input(
        &self,
        pos: BlockPos,
        on: BlockStateId,
        off: BlockStateId,
        current: bool,
    ) -> Input {
        Input {
            pos,
            on,
            off,
            current,
        }
    }
}

struct Input {
    pos: BlockPos,
    on: BlockStateId,
    off: BlockStateId,
    current: bool,
}

struct World {
    level: Cells,
    ticks: Ticks,
    inputs: Vec<Input>,
}

impl World {
    fn new(ids: &Ids, seed: u64) -> BenchResult<Self> {
        let mut ticks = Ticks::new(seed as i32);
        // Every circuit here lives inside x,z in [-2, 112] / [-2, 64].
        for x in -2..=8 {
            for z in -2..=9 {
                ticks.add_empty_chunk(ChunkPos::new(x, z))?;
            }
        }
        Ok(Self {
            level: Cells {
                cells: HashMap::new(),
                air: ids.air,
                random: LegacyRandom::new(seed as i64),
                time: 0,
                analog: HashMap::new(),
            },
            ticks,
            inputs: Vec::new(),
        })
    }
    /// Raw storage write (world generation): floors and stair supports.
    fn put(&mut self, pos: BlockPos, state: BlockStateId) {
        self.level.set_raw(pos, state);
    }
    /// A real block placement / `setBlock`, with neighbour + shape updates.
    fn set(&mut self, b: &Behaviours, pos: BlockPos, state: BlockStateId) {
        b.set_block(
            &mut self.level,
            &mut self.ticks,
            pos,
            state,
            flags::UPDATE_ALL,
        );
    }
    fn floor(&mut self, ids: &Ids, x0: i32, x1: i32, z0: i32, z1: i32) {
        for x in x0..=x1 {
            for z in z0..=z1 {
                self.put(BlockPos::new(x, 63, z), ids.stone);
            }
        }
    }
    fn wire(&mut self, b: &Behaviours, ids: &Ids, x: i32, y: i32, z: i32) {
        self.set(b, BlockPos::new(x, y, z), ids.wire);
    }
    /// One server tick's block work, as the probe fixtures drive it.
    fn tick_one(&mut self, b: &Behaviours) {
        self.level.time += 1;
        b.tick_level_blocks(&mut self.level, &mut self.ticks);
        b.tick_block_entities(&mut self.level, &mut self.ticks);
    }
    fn settle(&mut self, b: &Behaviours, ticks: usize) {
        for _ in 0..ticks {
            self.tick_one(b);
        }
    }
    fn hash(&self) -> u64 {
        let mut hash: u64 = (self.ticks.blocks.count() as u64) * 0x100_0000_01B3
            + (self.ticks.fluids.count() as u64) * 0x9E37_79B9;
        for (&pos, &state) in &self.level.cells {
            hash = hash.wrapping_add(mix(pos.x, pos.y, pos.z, state.0 as u64));
        }
        for (&pos, &out) in &self.ticks.comparator_outputs {
            hash = hash.wrapping_add(mix(
                pos.x,
                pos.y,
                pos.z,
                1_000_000u64.wrapping_add(out as u64),
            ));
        }
        hash
    }
    fn apply_inputs(&mut self, b: &Behaviours, seed: u64, cycle: u64) -> u64 {
        let mut toggles = 0;
        for (i, input) in self.inputs.iter_mut().enumerate() {
            let want = desired(seed, i, cycle);
            if want != input.current {
                let state = if want { input.on } else { input.off };
                b.set_block(
                    &mut self.level,
                    &mut self.ticks,
                    input.pos,
                    state,
                    flags::UPDATE_ALL,
                );
                input.current = want;
                toggles += 1;
            }
        }
        toggles
    }
}

#[derive(Clone, Copy)]
struct Config {
    seed: u64,
    small: bool,
    cycles: u64,
    ticks_per_cycle: u64,
    repeats: usize,
}

fn pos(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

/// Four 15-wire runs refreshed by repeaters of delay 1..4, a south
/// branch mid-run, and a lamp at the far end.
fn build_long_wire(b: &Behaviours, ids: &Ids, _cfg: &Config, w: &mut World) {
    w.floor(ids, -2, 84, -2, 5);
    w.set(b, pos(0, 64, 0), ids.lever_off);
    w.inputs.push(ids.lever_input(pos(0, 64, 0)));
    let mut x = 1;
    for seg in 0..4 {
        for _ in 0..14 {
            w.wire(b, ids, x, 64, 0);
            x += 1;
        }
        w.set(b, pos(x, 64, 0), ids.repeater[seg]);
        x += 1;
    }
    for _ in 0..10 {
        w.wire(b, ids, x, 64, 0);
        x += 1;
    }
    w.set(b, pos(x, 64, 0), ids.lamp);
    // South branch off the third run.
    for z in 1..=3 {
        w.wire(b, ids, 40, 64, z);
    }
    w.set(b, pos(40, 64, 4), ids.lamp);
}

/// A wire climbing twelve steps, a short top, then descending twelve
/// steps across the gap pattern and out along the floor to a lamp.
fn build_vertical(b: &Behaviours, ids: &Ids, _cfg: &Config, w: &mut World) {
    w.floor(ids, -2, 36, -2, 2);
    w.set(b, pos(0, 64, 0), ids.lever_off);
    w.inputs.push(ids.lever_input(pos(0, 64, 0)));
    w.wire(b, ids, 1, 64, 0);
    for i in 1..=12 {
        w.put(pos(1 + i, 63 + i, 0), ids.stone);
        w.wire(b, ids, 1 + i, 64 + i, 0);
    }
    // Refresh on the top plateau and again at the foot, or the signal
    // dies of decay long before the lamp (the run is over 15 wires).
    w.put(pos(14, 75, 0), ids.stone);
    w.set(b, pos(14, 76, 0), ids.repeater[0]);
    w.put(pos(15, 75, 0), ids.stone);
    w.wire(b, ids, 15, 76, 0);
    for i in 1..=12 {
        w.put(pos(15 + i, 75 - i, 0), ids.stone);
        w.wire(b, ids, 15 + i, 76 - i, 0);
    }
    w.set(b, pos(28, 64, 0), ids.repeater[1]);
    for x in 29..=32 {
        w.wire(b, ids, x, 64, 0);
    }
    w.set(b, pos(33, 64, 0), ids.lamp);
}

/// Two comparator rows (subtract, then compare) behind different-delay
/// repeater pairs, with side lever lines, and a locking diode beside
/// the second row's first repeater whose feed toggles.
fn build_repeater_comparator(b: &Behaviours, ids: &Ids, _cfg: &Config, w: &mut World) {
    w.floor(ids, -2, 20, -2, 22);
    // Row A (z = 0): comparator subtracts a 12-signal side line from a
    // 12-signal main line; output runs repeaters of delay 2 then 4.
    build_comparator_row(b, ids, w, 0, ids.comparator_subtract_west, [1, 3]);
    // Row B (z = 8): compare a 10-signal main line against a 5-signal
    // side line; repeaters of delay 1 then 3.
    build_comparator_row(b, ids, w, 8, ids.comparator_compare_west, [0, 2]);
    // Locking diode: south of row B's first repeater (x = 9, z = 8),
    // fed from further south by a toggling power block.
    w.set(b, pos(9, 64, 9), ids.comparator_south);
    w.inputs
        .push(ids.block_input(pos(9, 64, 10), ids.power_block, ids.air, false));
}

#[allow(clippy::too_many_arguments)]
fn build_comparator_row(
    b: &Behaviours,
    ids: &Ids,
    w: &mut World,
    z: i32,
    comparator: BlockStateId,
    delays: [usize; 2],
) {
    let main_len = if z == 0 { 4 } else { 6 };
    let side_len = if z == 0 { 4 } else { 11 };
    let comp_x = 1 + main_len;
    // Main (west) lever line.
    w.set(b, pos(0, 64, z), ids.lever_off);
    w.inputs.push(ids.lever_input(pos(0, 64, z)));
    for x in 1..=main_len {
        w.wire(b, ids, x, 64, z);
    }
    // Side (south) lever line, ending beside the comparator.
    w.set(b, pos(comp_x, 64, z + 1 + side_len), ids.lever_off);
    w.inputs
        .push(ids.lever_input(pos(comp_x, 64, z + 1 + side_len)));
    for i in 1..=side_len {
        w.wire(b, ids, comp_x, 64, z + 1 + side_len - i);
    }
    w.set(b, pos(comp_x, 64, z), comparator);
    w.wire(b, ids, comp_x + 1, 64, z);
    w.set(b, pos(comp_x + 2, 64, z), ids.repeater[delays[0]]);
    w.wire(b, ids, comp_x + 3, 64, z);
    w.set(b, pos(comp_x + 4, 64, z), ids.repeater[delays[1]]);
    w.wire(b, ids, comp_x + 5, 64, z);
    w.set(b, pos(comp_x + 6, 64, z), ids.lamp);
}

/// Normal and sticky pistons pushing single stones, an observer that
/// pulses on its faced block toggling, and a second observer watching
/// the normal piston's pushed stone arrive.
fn build_piston_observer(b: &Behaviours, ids: &Ids, _cfg: &Config, w: &mut World) {
    w.floor(ids, -2, 12, -2, 10);
    // Normal piston at x = 4, stone ahead, toggled power block behind.
    w.set(b, pos(4, 64, 0), ids.piston);
    w.set(b, pos(5, 64, 0), ids.stone);
    w.inputs
        .push(ids.block_input(pos(3, 64, 0), ids.power_block, ids.air, false));
    // Sticky piston row at z = 4.
    w.set(b, pos(4, 64, 4), ids.sticky_piston);
    w.set(b, pos(5, 64, 4), ids.stone);
    w.inputs
        .push(ids.block_input(pos(3, 64, 4), ids.power_block, ids.air, false));
    // Observer clock at z = 8: faced block toggles stone/air, lamp behind.
    w.put(pos(5, 64, 8), ids.stone);
    w.set(b, pos(4, 64, 8), ids.observer_east);
    w.set(b, pos(3, 64, 8), ids.lamp);
    w.inputs
        .push(ids.block_input(pos(5, 64, 8), ids.stone, ids.air, true));
    // Observer at x = 7 facing west watches the pushed stone land at x = 6.
    w.set(b, pos(7, 64, 0), ids.observer_west);
    w.set(b, pos(8, 64, 0), ids.lamp);
}

/// Twelve parallel lever/wire/repeater rows cross-linked at two
/// columns, lamps at every row end, plus a plan-diagonal zig-zag
/// branch off the last row. The phase future optimisations stress.
fn build_large_network(b: &Behaviours, ids: &Ids, cfg: &Config, w: &mut World) {
    let rows: i32 = if cfg.small { 6 } else { 12 };
    let last_z = (rows - 1) * 3;
    w.floor(ids, -2, 66, -2, last_z + 7);
    for row in 0..rows {
        let z = row * 3;
        w.set(b, pos(0, 64, z), ids.lever_off);
        w.inputs.push(ids.lever_input(pos(0, 64, z)));
        let mut x = 1;
        for seg in 0..3 {
            for _ in 0..14 {
                w.wire(b, ids, x, 64, z);
                x += 1;
            }
            let delay = (row as usize + seg as usize) % 4;
            w.set(b, pos(x, 64, z), ids.repeater[delay]);
            x += 1;
        }
        for _ in 0..14 {
            w.wire(b, ids, x, 64, z);
            x += 1;
        }
        w.set(b, pos(x, 64, z), ids.lamp);
    }
    // Cross-links joining each pair of neighbouring rows.
    for link_x in [20, 40] {
        for row in 0..rows - 1 {
            let z = row * 3;
            w.wire(b, ids, link_x, 64, z + 1);
            w.wire(b, ids, link_x, 64, z + 2);
        }
    }
    // Diagonal branch off the last row: a staircase in plan, alternating
    // south/east steps. Wires connect only to face-adjacent neighbours
    // (`wire_connection_state` queries the four horizontal sides), so a
    // purely diagonal placement would conduct nothing. Tapped just past
    // the row's last repeater (x = 46, power 15) so the 8-wire branch
    // still reaches its lamp at power 7.
    let mut branch_x = 46;
    let mut branch_z = last_z;
    for _ in 0..4 {
        branch_z += 1;
        w.wire(b, ids, branch_x, 64, branch_z);
        branch_x += 1;
        w.wire(b, ids, branch_x, 64, branch_z);
    }
    w.set(b, pos(branch_x + 1, 64, branch_z), ids.lamp);
}

struct Phase {
    name: &'static str,
    build: fn(&Behaviours, &Ids, &Config, &mut World),
}

const PHASES: &[Phase] = &[
    Phase {
        name: "long_wire",
        build: build_long_wire,
    },
    Phase {
        name: "vertical",
        build: build_vertical,
    },
    Phase {
        name: "repeater_comparator",
        build: build_repeater_comparator,
    },
    Phase {
        name: "piston_observer",
        build: build_piston_observer,
    },
    Phase {
        name: "large_network",
        build: build_large_network,
    },
];

fn median(values: &mut [f64]) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    let high = values.len() / 2;
    if values.len().is_multiple_of(2) {
        values[high - 1].midpoint(values[high])
    } else {
        values[high]
    }
}

fn stats(samples: &[f64]) -> Value {
    assert!(!samples.is_empty(), "benchmark must record a sample");
    let mut scratch = samples.to_vec();
    let middle = median(&mut scratch);
    for (dev, &s) in scratch.iter_mut().zip(samples) {
        *dev = (s - middle).abs();
    }
    let mad = median(&mut scratch);
    let ratio = if middle != 0.0 {
        mad / middle.abs()
    } else if mad == 0.0 {
        0.0
    } else {
        f64::NAN
    };
    json!({
        "samples": samples,
        "median": middle,
        "mad": mad,
        "mad_over_median": ratio,
    })
}

fn run_phase(
    b: &Behaviours,
    ids: &Ids,
    registry: &BlockRegistry,
    phase: &Phase,
    cfg: &Config,
) -> BenchResult<Value> {
    let mut tick_samples = Vec::with_capacity(cfg.repeats);
    let mut toggle_samples = Vec::with_capacity(cfg.repeats);
    let mut expected_hash: Option<u64> = None;
    let mut blocks = 0usize;
    let mut inputs = 0usize;
    let mut toggles = 0u64;
    for _ in 0..cfg.repeats {
        let mut world = World::new(ids, cfg.seed)?;
        (phase.build)(b, ids, cfg, &mut world);
        blocks = world.level.cells.len();
        inputs = world.inputs.len();
        world.settle(b, 4);
        let mut toggle_ns = 0f64;
        let mut tick_ns = 0f64;
        for cycle in 0..cfg.cycles {
            let start = Instant::now();
            toggles += world.apply_inputs(b, cfg.seed, cycle);
            toggle_ns += start.elapsed().as_secs_f64() * 1e9;
            let start = Instant::now();
            for _ in 0..cfg.ticks_per_cycle {
                world.tick_one(b);
            }
            tick_ns += start.elapsed().as_secs_f64() * 1e9;
        }
        // Let repeater/lamp/observer ticks still in flight land, so the
        // hashed end state is the settled circuit, not a mid-flight one.
        world.settle(b, 8);
        if std::env::var_os("REDSTONE_BENCH_DUMP").is_some() {
            let mut cells: Vec<_> = world.level.cells.iter().collect();
            cells.sort_by_key(|&(&p, _)| (p.x, p.y, p.z));
            for (p, &state) in cells {
                if p.y == 63 {
                    continue;
                }
                let desc = registry.state(state);
                match desc {
                    Some(d) => eprintln!(
                        "DUMP {} {},{},{} {} {:?}",
                        phase.name, p.x, p.y, p.z, d.name, d.properties
                    ),
                    None => eprintln!(
                        "DUMP {} {},{},{} state#{}",
                        phase.name, p.x, p.y, p.z, state.0
                    ),
                }
            }
            eprintln!(
                "DUMP {} pending_blocks={} pending_fluids={} block_events={}",
                phase.name,
                world.ticks.blocks.count(),
                world.ticks.fluids.count(),
                world.ticks.block_events.len()
            );
        }
        let hash = world.hash();
        match expected_hash {
            None => expected_hash = Some(hash),
            Some(e) if e == hash => {}
            Some(e) => {
                return Err(format!(
                    "redstone_bench: phase {} hash mismatch across repeats: {e:#018x} != {hash:#018x}",
                    phase.name
                )
                .into());
            }
        }
        toggle_samples.push(toggle_ns / cfg.cycles.max(1) as f64);
        tick_samples.push(tick_ns / (cfg.cycles * cfg.ticks_per_cycle).max(1) as f64);
    }
    Ok(json!({
        "phase": phase.name,
        "blocks_at_build": blocks,
        "inputs": inputs,
        "toggles_applied_total": toggles,
        "hash": format!("{:#018x}", expected_hash.unwrap()),
        "toggle_ns_per_cycle": stats(&toggle_samples),
        "tick_ns_per_tick": stats(&tick_samples),
    }))
}

fn usage() -> &'static str {
    "usage: redstone_bench <prepared-resources> [--json] [--small] [--seed N] \
     [--cycles N] [--ticks-per-cycle N] [--repeats N]"
}

fn main() -> BenchResult<()> {
    let mut resources: Option<String> = None;
    let mut as_json = false;
    let mut cfg = Config {
        seed: 0x5EED_1234,
        small: false,
        cycles: 120,
        ticks_per_cycle: 4,
        repeats: 5,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => as_json = true,
            "--small" => {
                cfg.small = true;
                cfg.cycles = 6;
                cfg.ticks_per_cycle = 2;
                cfg.repeats = 1;
            }
            "--seed" => cfg.seed = args.next().ok_or("--seed needs a value")?.parse()?,
            "--cycles" => cfg.cycles = args.next().ok_or("--cycles needs a value")?.parse()?,
            "--ticks-per-cycle" => {
                cfg.ticks_per_cycle = args
                    .next()
                    .ok_or("--ticks-per-cycle needs a value")?
                    .parse()?
            }
            "--repeats" => cfg.repeats = args.next().ok_or("--repeats needs a value")?.parse()?,
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(());
            }
            other if other.starts_with("--") => {
                return Err(format!("unknown argument: {other}").into());
            }
            other => {
                if resources.is_some() {
                    return Err(format!("unexpected argument: {other}").into());
                }
                resources = Some(other.to_string());
            }
        }
    }
    if cfg.repeats == 0 || cfg.cycles == 0 || cfg.ticks_per_cycle == 0 {
        return Err("--repeats, --cycles and --ticks-per-cycle must be positive".into());
    }
    let root = match resources {
        Some(r) => r,
        None => std::env::var("HORIZON_TEST_RESOURCES")
            .map_err(|_| format!("resource directory argument missing\n{}", usage()))?,
    };
    let registry = load_registry(std::path::Path::new(&root))?;
    let behaviours = Behaviours::load(&registry, std::path::Path::new(&root))?;
    let ids = Ids::load(&registry);
    // Warm the behaviours' lazy tables once, outside every phase.
    let mut warm = World::new(&ids, cfg.seed)?;
    build_long_wire(&behaviours, &ids, &cfg, &mut warm);
    warm.settle(&behaviours, 4);

    let mut modes = Vec::new();
    for phase in PHASES {
        modes.push(run_phase(&behaviours, &ids, &registry, phase, &cfg)?);
    }
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "benchmark": "redstone_bench",
                "seed": cfg.seed,
                "small": cfg.small,
                "cycles": cfg.cycles,
                "ticks_per_cycle": cfg.ticks_per_cycle,
                "repeats": cfg.repeats,
                "phases": modes,
            }))?
        );
    } else {
        println!(
            "redstone_bench seed={} small={} cycles={} ticks/cycle={} repeats={}",
            cfg.seed, cfg.small, cfg.cycles, cfg.ticks_per_cycle, cfg.repeats
        );
        for mode in &modes {
            let tick = &mode["tick_ns_per_tick"];
            let tog = &mode["toggle_ns_per_cycle"];
            println!(
                "{} ({} blocks, {} inputs, hash {}) tick: median {:.1} ns/tick \
                 MAD {:.1} ({:.2}%), toggle: median {:.1} ns/cycle MAD {:.1} ({:.2}%)",
                mode["phase"],
                mode["blocks_at_build"],
                mode["inputs"],
                mode["hash"],
                tick["median"].as_f64().unwrap(),
                tick["mad"].as_f64().unwrap(),
                tick["mad_over_median"].as_f64().unwrap_or(f64::NAN) * 100.0,
                tog["median"].as_f64().unwrap(),
                tog["mad"].as_f64().unwrap(),
                tog["mad_over_median"].as_f64().unwrap_or(f64::NAN) * 100.0,
            );
        }
    }
    Ok(())
}
