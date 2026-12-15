//! Deterministic in-process bench for scheduled fluid ticking and spreading.
//!
//! Builds one fixed-seed world of nine separated fluid sites over the real
//! prepared 26.3 behaviours, then runs a fixed number of vanilla level ticks
//! (`tick_scheduled` inside `handlingTick`, plus a fixed ordered sample of
//! lava random ticks through `Behaviours::random_tick`, as the lava-flood
//! scene samples them). Sites:
//!
//! 1. `falling_water` — water columns over a stone basin.
//! 2. `flat_water` — sideways water spread on a flat stone floor.
//! 3. `flat_lava` — sideways lava spread on a flat stone floor.
//! 4. `lava_meets_water` — lava and water sources flowing at each other.
//! 5. `waterlogged` — waterlogged oak fences/stairs fed by a water source,
//!    so neighbour shape updates schedule their water ticks.
//! 6. `slope_water` — water descending a stone staircase.
//! 7. `lava_fall_to_water` — a falling lava column beside a water pool.
//! 8. `basin_drain` — water filling a walled basin and leaving by its gap.
//! 9. `drying_flows` — source-less flowing water/lava, and a flowing cell
//!    flanked by two sources, which converts it to a source.
//!
//! Setup writes floors raw (as world generation does) and places every fluid
//! source and waterlogged block through `Behaviours::set_block`, so the ticks
//! under test are the ones vanilla placement schedules.
//!
//! Usage: `fluids_bench [ROOT] [--json] [--repeats N] [--ticks N] [--seed S]
//! [--small]`. `ROOT` is the prepared resource dir (e.g.
//! `.local/horizon-client/26.3`); without it, `HORIZON_TEST_RESOURCES`, then
//! `HORIZON_RESOURCES`, then the checkout's prepared root are used, and a
//! missing root is an error naming the missing file. `--small` is the
//! callgrind mode: the same geometry, 90 ticks, one repeat, no warmup.
//!
//! Each repeat rebuilds the world from the same seed and replays the same
//! tick and random-tick order. The end state (scanned cells in coordinate
//! order, pending block/fluid tick queues canonically sorted, the level
//! random's next draw, the fluid-ask count) is hashed with SHA-256; the
//! process exits non-zero if any repeat's hash or counts differ. Setup and
//! end-hash times are reported per repeat; the tick phases per tick. The
//! hash pass itself is not timed into the tick phases.
use horizon_core::{
    position::{BlockPos, ChunkPos},
    random::{LegacyRandom, RandomSource},
};
use horizon_world::{
    fluid::FluidKind,
    level::{Behaviours, LevelAccess, Ticks, data::load_registry, flags},
    registry::{BlockRegistry, BlockStateId},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::PathBuf, time::Instant};

#[path = "support/bench_support.rs"]
mod bench_support;

/// Chunk span registered with the tick queues: x/z in `-4..4`, as the level
/// tests register. All sites and their spread stay inside it.
const CHUNKS: i32 = 4;
/// Coordinate bounds scanned for the end-state hash (x/z) and sanity-checked
/// against stray cells. Sites sit at ±32 with radius <= 12.
const SCAN: i32 = 52;
const Y_MIN: i32 = -4;
const Y_MAX: i32 = 24;
const DEFAULT_SEED: i64 = 42;

type Error = Box<dyn std::error::Error + Send + Sync>;

/// Map-backed level: the smallest `LevelAccess` that lets `Behaviours` run
/// scheduled and random ticks for real. Reads of unlisted cells are air,
/// every position is loaded, light is full sky / no block light, and fluid
/// ticks are always allowed (and counted).
struct Cells {
    cells: HashMap<BlockPos, BlockStateId>,
    air: BlockStateId,
    random: LegacyRandom,
    time: i64,
    fluid_asks: std::cell::Cell<u64>,
    events: u64,
}

impl horizon_world::level::BlockEntityNeighbors for Cells {}

impl LevelAccess for Cells {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.cells.get(&pos).copied().unwrap_or(self.air)
    }
    fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
        let old = self.block_state(pos);
        if state == self.air {
            self.cells.remove(&pos);
        } else {
            self.cells.insert(pos, state);
        }
        Some(old)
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
    fn block_light(&self, _pos: BlockPos) -> i32 {
        0
    }
    fn sky_light(&self, _pos: BlockPos) -> i32 {
        15
    }
    fn emit(&mut self, _event: horizon_world::level::LevelEvent) {
        self.events += 1;
    }
    fn allow_fluid_tick(&self, _pos: BlockPos, _fluid: &'static str) -> bool {
        self.fluid_asks.set(self.fluid_asks.get() + 1);
        true
    }
}

struct Fixture {
    registry: BlockRegistry,
    behaviours: Behaviours,
}

impl Fixture {
    fn state(&self, name: &str, props: &[(&str, &str)]) -> BlockStateId {
        let full = format!("minecraft:{name}");
        self.registry
            .tolerant_state_id(&full, props)
            .unwrap_or_else(|| panic!("unknown block state {full} {props:?}"))
    }
    fn name(&self, state: BlockStateId) -> &str {
        self.registry.state(state).map_or("?", |s| s.name.as_str())
    }
    fn is_waterlogged(&self, state: BlockStateId) -> bool {
        self.registry
            .state(state)
            .is_some_and(|s| s.properties.get("waterlogged").is_some_and(|v| v == "true"))
    }
}

fn at(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

/// Raw stone floor slab (world-generation style, no neighbour updates).
fn floor(level: &mut Cells, stone: BlockStateId, cx: i32, cz: i32, r: i32, y: i32) {
    for x in cx - r..=cx + r {
        for z in cz - r..=cz + r {
            level.cells.insert(at(x, y, z), stone);
        }
    }
}

fn put(level: &mut Cells, state: BlockStateId, x: i32, y: i32, z: i32) {
    level.cells.insert(at(x, y, z), state);
}

fn set(
    f: &Fixture,
    level: &mut Cells,
    ticks: &mut Ticks,
    state: BlockStateId,
    pos: BlockPos,
) -> Result<(), Error> {
    if !f
        .behaviours
        .set_block(level, ticks, pos, state, flags::UPDATE_ALL)
    {
        return Err(format!("set_block refused {} at {pos:?}", f.name(state)).into());
    }
    Ok(())
}

struct Built {
    level: Cells,
    ticks: Ticks,
    /// Lava source positions random-ticked once per level tick, fixed order.
    lava_positions: Vec<BlockPos>,
    geometry: serde_json::Value,
}

/// Build the nine-site world. Every source and waterlogged block goes through
/// `set_block`; floors, walls and steps are raw writes.
fn build(f: &Fixture, seed: i64) -> Result<Built, Error> {
    let air = f
        .registry
        .default_state("minecraft:air")
        .ok_or("registry has no air")?;
    let mut level = Cells {
        cells: HashMap::new(),
        air,
        random: LegacyRandom::new(seed),
        time: 0,
        fluid_asks: std::cell::Cell::new(0),
        events: 0,
    };
    let mut ticks = Ticks::new(seed as i32);
    for x in -CHUNKS..CHUNKS {
        for z in -CHUNKS..CHUNKS {
            ticks.add_empty_chunk(ChunkPos::new(x, z))?;
        }
    }
    let stone = f.state("stone", &[]);
    let water = f.state("water", &[]);
    let lava = f.state("lava", &[]);
    let mut lava_positions = Vec::new();

    // 1. Falling water: a tall column and four shorter ones over one basin.
    {
        let (cx, cz) = (-32, -32);
        // Radius 14: a landing column at offset 5 flows at most 7 further,
        // so no flow reaches the rim and falls off the world.
        floor(&mut level, stone, cx, cz, 14, 0);
        for (dx, dz, top) in [(0, 0, 10), (-5, -5, 8), (5, -5, 8), (-5, 5, 8), (5, 5, 8)] {
            set(f, &mut level, &mut ticks, water, at(cx + dx, top, cz + dz))?;
        }
    }
    // 2. Flat water spread.
    {
        let (cx, cz) = (0, -32);
        floor(&mut level, stone, cx, cz, 9, 0);
        set(f, &mut level, &mut ticks, water, at(cx, 1, cz))?;
    }
    // 3. Flat lava spread, with a stone overhang for its random tick to probe.
    {
        let (cx, cz) = (32, -32);
        floor(&mut level, stone, cx, cz, 9, 0);
        for dx in -1..=1 {
            for dz in -1..=1 {
                if dx == 0 && dz == 0 {
                    continue;
                }
                put(&mut level, stone, cx + dx, 2, cz + dz);
            }
        }
        let src = at(cx, 1, cz);
        set(f, &mut level, &mut ticks, lava, src)?;
        lava_positions.push(src);
    }
    // 4. Lava and water flowing at each other on one floor.
    {
        let (cx, cz) = (-32, 0);
        floor(&mut level, stone, cx, cz, 12, 0);
        let src = at(cx - 2, 1, cz);
        set(f, &mut level, &mut ticks, lava, src)?;
        lava_positions.push(src);
        set(f, &mut level, &mut ticks, water, at(cx + 2, 1, cz))?;
    }
    // 5. Waterlogged fences and stairs fed by a water source at the west end.
    {
        let (cx, cz) = (0, 0);
        floor(&mut level, stone, cx, cz, 14, 0);
        let wet_fence = f.state("oak_fence", &[("waterlogged", "true")]);
        let dry_fence = f.state("oak_fence", &[("waterlogged", "false")]);
        let wet_stairs = f.state("oak_stairs", &[("waterlogged", "true")]);
        let dry_stairs = f.state("oak_stairs", &[("waterlogged", "false")]);
        for dx in -3..=3 {
            set(f, &mut level, &mut ticks, wet_fence, at(cx + dx, 1, cz))?;
        }
        for dz in [-2, 2] {
            set(f, &mut level, &mut ticks, wet_stairs, at(cx, 1, cz + dz))?;
            set(f, &mut level, &mut ticks, dry_fence, at(cx - 3, 1, cz + dz))?;
            set(
                f,
                &mut level,
                &mut ticks,
                dry_stairs,
                at(cx + 3, 1, cz + dz),
            )?;
        }
        set(f, &mut level, &mut ticks, water, at(cx - 6, 1, cz))?;
    }
    // 6. Water descending a four-step stone staircase, eastward, in a walled
    // channel: a back wall and side walls leave the downhill step as the
    // only way out, so slope search cannot take the water off the west lip.
    {
        let (cx, cz) = (32, 0);
        floor(&mut level, stone, cx + 2, cz, 12, 0);
        for (step, top) in (0..4).map(|s| (s, 4 - s)) {
            for x in cx - 6 + step * 3..=cx - 4 + step * 3 {
                for z in cz - 6..=cz + 6 {
                    for y in 0..=top {
                        put(&mut level, stone, x, y, z);
                    }
                }
            }
        }
        for z in cz - 2..=cz + 2 {
            for y in 5..=6 {
                put(&mut level, stone, cx - 7, y, z);
            }
        }
        for x in cx - 6..=cx + 5 {
            let step = ((x - (cx - 6)) / 3).min(3);
            let standing = 5 - step;
            for dz in [-2, 2] {
                for y in standing..=standing + 1 {
                    put(&mut level, stone, x, y, cz + dz);
                }
            }
        }
        set(f, &mut level, &mut ticks, water, at(cx - 6, 5, cz))?;
    }
    // 7. Falling lava beside a 3x3 water pool: the short column lands just
    // west of the pool, where its landing cell meets the water. The drop is
    // only two lava steps (30 ticks each) so the contact happens well
    // inside even the 90-tick small mode.
    {
        let (cx, cz) = (-32, 32);
        floor(&mut level, stone, cx, cz, 12, 0);
        for dx in 2..=4 {
            for dz in -1..=1 {
                set(f, &mut level, &mut ticks, water, at(cx + dx, 1, cz + dz))?;
            }
        }
        let src = at(cx + 1, 3, cz);
        set(f, &mut level, &mut ticks, lava, src)?;
        lava_positions.push(src);
    }
    // 8. Walled basin with one gap in the east wall and a lower apron outside.
    {
        let (cx, cz) = (0, 32);
        floor(&mut level, stone, cx, cz, 8, 0);
        for d in -8..=8 {
            for (x, z) in [
                (cx + d, cz - 8),
                (cx + d, cz + 8),
                (cx - 8, cz + d),
                (cx + 8, cz + d),
            ] {
                if x == cx + 8 && z == cz {
                    continue; // the drain gap
                }
                put(&mut level, stone, x, 1, z);
            }
        }
        // Outside the gap: apron at y=0, then a step down to y=-2.
        for x in cx + 9..=cx + 12 {
            for z in cz - 3..=cz + 3 {
                put(&mut level, stone, x, 0, z);
            }
        }
        // Catch floor for every flow that falls off a floor edge above it:
        // the basin drain's landings (x=9..13, z=28..36) and the
        // drying-flows site's north-edge fall (x=30..36, z=22), each
        // spreading at most 7 further on it. Every edge is at least 8
        // cells past the furthest landing, so no flow reaches an edge
        // and falls out of the world within the scanned bounds.
        for x in 1..=44 {
            for z in 14..=44 {
                put(&mut level, stone, x, -2, z);
            }
        }
        // Two steps west of the gap: with drop-off 1 the flow still has
        // amount left at the gap, across the apron, and down to the lower
        // floor (a source at the basin centre would run dry at x=7).
        set(f, &mut level, &mut ticks, water, at(cx + 6, 1, cz))?;
    }
    // 9. Source-less flowing cells (they dry), plus a flowing cell flanked
    // by two sources over stone: conversion to a source needs two eligible
    // horizontal source neighbours, so one neighbour could only strengthen it.
    {
        let (cx, cz) = (32, 32);
        floor(&mut level, stone, cx, cz, 9, 0);
        let flow_water = f.state("water", &[("level", "3"), ("falling", "false")]);
        let flow_lava = f.state("lava", &[("level", "3"), ("falling", "false")]);
        set(f, &mut level, &mut ticks, flow_water, at(cx - 3, 1, cz))?;
        let src = at(cx + 3, 1, cz);
        set(f, &mut level, &mut ticks, flow_lava, src)?;
        lava_positions.push(at(cx + 3, 1, cz));
        set(f, &mut level, &mut ticks, water, at(cx, 1, cz - 4))?;
        set(f, &mut level, &mut ticks, water, at(cx + 1, 1, cz - 5))?;
        let near_source = f.state("water", &[("level", "5"), ("falling", "false")]);
        set(
            f,
            &mut level,
            &mut ticks,
            near_source,
            at(cx + 1, 1, cz - 4),
        )?;
    }

    // Geometry census of the world as built, for the report and sanity gate.
    let (mut water_src, mut lava_src, mut wet) = (0usize, 0usize, 0usize);
    for &state in level.cells.values() {
        match f.behaviours.fluid(state).kind() {
            FluidKind::Water => water_src += 1,
            FluidKind::Lava => lava_src += 1,
            _ => {}
        }
        if f.is_waterlogged(state) {
            wet += 1;
        }
    }
    if water_src < 8 || lava_src < 3 || wet < 8 {
        return Err(format!(
            "fixture too thin: {water_src} water sources, {lava_src} lava sources, \
             {wet} waterlogged cells"
        )
        .into());
    }
    let geometry = json!({
        "sites": ["falling_water", "flat_water", "flat_lava", "lava_meets_water",
                  "waterlogged", "slope_water", "lava_fall_to_water", "basin_drain",
                  "drying_flows"],
        "water_sources": water_src,
        "lava_sources": lava_src,
        "waterlogged_cells": wet,
        "falling_water_columns": 5,
        "falling_lava_columns": 1,
        "lava_random_tick_positions": lava_positions.len(),
        "non_air_cells": level.cells.len(),
    });
    Ok(Built {
        level,
        ticks,
        lava_positions,
        geometry,
    })
}

/// SHA-256 over the scanned end state: every cell in coordinate order, the
/// pending tick queues sorted canonically, the next level-random draw and
/// the fluid-ask count. Also returns the summary counts the repeats must
/// agree on.
fn end_hash(f: &Fixture, built: &Built) -> (String, serde_json::Value) {
    let level = &built.level;
    let mut hasher = Sha256::new();
    let mut non_air = 0u64;
    for x in -SCAN..=SCAN {
        for y in Y_MIN..=Y_MAX {
            for z in -SCAN..=SCAN {
                let state = level.block_state(at(x, y, z));
                if state != level.air {
                    non_air += 1;
                }
                push_i64(&mut hasher, i64::from(x));
                push_i64(&mut hasher, i64::from(y));
                push_i64(&mut hasher, i64::from(z));
                hasher.update(state.0.to_le_bytes());
            }
        }
    }
    // Any write outside the scanned box would escape the hash; say so via
    // the count the caller compares (and it also fails the run there).
    let mut outside_positions: Vec<(i32, i32, i32)> = level
        .cells
        .keys()
        .filter(|p| p.x.abs() > SCAN || p.z.abs() > SCAN || p.y < Y_MIN || p.y > Y_MAX)
        .map(|p| (p.x, p.y, p.z))
        .collect();
    outside_positions.sort_unstable();
    let outside = outside_positions.len() as u64;
    let outside_sample: Vec<String> = outside_positions
        .iter()
        .take(5)
        .map(|(x, y, z)| format!("{x},{y},{z}"))
        .collect();
    let mut pending: Vec<(i64, i64, i64, i64, i64, i64, i64)> = Vec::new();
    for cx in -CHUNKS..CHUNKS {
        for cz in -CHUNKS..CHUNKS {
            let chunk = ChunkPos::new(cx, cz);
            if let Some(c) = built.ticks.blocks.chunk(chunk) {
                for t in c.queued() {
                    pending.push((
                        0,
                        i64::from(t.pos.x),
                        i64::from(t.pos.y),
                        i64::from(t.pos.z),
                        i64::from(t.kind.0),
                        t.trigger_tick - level.time,
                        t.priority as i64,
                    ));
                }
            }
            if let Some(c) = built.ticks.fluids.chunk(chunk) {
                for t in c.queued() {
                    pending.push((
                        1,
                        i64::from(t.pos.x),
                        i64::from(t.pos.y),
                        i64::from(t.pos.z),
                        i64::from(t.kind.0),
                        t.trigger_tick - level.time,
                        t.priority as i64,
                    ));
                }
            }
        }
    }
    pending.sort_unstable();
    for row in &pending {
        let (a, b, c, d, e, f, g) = *row;
        for v in [a, b, c, d, e, f, g] {
            push_i64(&mut hasher, v);
        }
    }
    let mut random = level.random.clone();
    push_i64(&mut hasher, random.next_long());
    push_i64(
        &mut hasher,
        i64::try_from(level.fluid_asks.get()).unwrap_or(-1),
    );
    push_i64(&mut hasher, level.time);
    let summary = json!({
        "non_air_cells": non_air,
        "cells_outside_scan": outside,
        "outside_sample": outside_sample,
        "pending_ticks": pending.len(),
        "fluid_asks": level.fluid_asks.get(),
        "level_events": level.events,
        "obsidian_cells": count_named(f, level, "obsidian"),
        "cobblestone_cells": count_named(f, level, "cobblestone"),
    });
    (format!("{:x}", hasher.finalize()), summary)
}

fn push_i64(hasher: &mut Sha256, v: i64) {
    hasher.update(v.to_le_bytes());
}

fn count_named(f: &Fixture, level: &Cells, short: &str) -> usize {
    let full = format!("minecraft:{short}");
    level.cells.values().filter(|&&s| f.name(s) == full).count()
}

/// Cells with block `short` inside an inclusive box, so each site's outcome
/// is checked at that site and cannot be satisfied by another site's result.
#[allow(clippy::too_many_arguments)]
fn count_named_in(
    f: &Fixture,
    level: &Cells,
    short: &str,
    x0: i32,
    x1: i32,
    y: i32,
    z0: i32,
    z1: i32,
) -> usize {
    let full = format!("minecraft:{short}");
    (x0..=x1)
        .map(|x| {
            (z0..=z1)
                .filter(|&z| f.name(level.block_state(at(x, y, z))) == full)
                .count()
        })
        .sum()
}

fn is_fluid_kind(f: &Fixture, state: BlockStateId, water: bool) -> bool {
    match f.behaviours.fluid(state).kind() {
        FluidKind::Water | FluidKind::FlowingWater => water,
        FluidKind::Lava | FluidKind::FlowingLava => !water,
        _ => false,
    }
}

/// Post-run sanity: the fixture must have exercised its paths, not merely
/// ticked empty air. Thresholds assume at least 90 ticks (the small mode).
fn sanity(f: &Fixture, level: &Cells, ticks_run: usize) -> Result<(), Error> {
    if ticks_run < 90 {
        return Ok(());
    }
    let get = |x: i32, y: i32, z: i32| level.block_state(at(x, y, z));
    let check = |what: &str, ok: bool| -> Result<(), Error> {
        if ok {
            Ok(())
        } else {
            Err(format!("sanity failed: {what}").into())
        }
    };
    check("falling water reached its basin floor", {
        let mut ok = false;
        for dx in -3..=3 {
            for dz in -3..=3 {
                ok |= is_fluid_kind(f, get(-32 + dx, 1, -32 + dz), true);
            }
        }
        ok
    })?;
    check(
        "flat water spread at least 5 blocks",
        is_fluid_kind(f, get(5, 1, -32), true),
    )?;
    check(
        "flat lava spread at least 2 blocks",
        is_fluid_kind(f, get(34, 1, -32), false),
    )?;
    check(
        "lava met water (obsidian or cobblestone formed at lava_meets_water)",
        count_named(f, level, "obsidian") + count_named(f, level, "cobblestone") >= 1,
    )?;
    // The pool's water flows west into the landing cell, so the falling
    // lava meets it spreading down and turns that cell to stone (the
    // down-into-water conversion), not cobblestone. No stone starts at
    // y=1 in this box, so any stone there is this site's own product.
    check(
        "falling lava met the pool water at lava_fall_to_water",
        count_named_in(f, level, "obsidian", -33, -28, 1, 30, 34)
            + count_named_in(f, level, "cobblestone", -33, -28, 1, 30, 34)
            + count_named_in(f, level, "stone", -33, -28, 1, 30, 34)
            >= 1,
    )?;
    check(
        "basin water drained through the gap onto the apron and lower floor",
        {
            let mut apron = false;
            for x in 9..=12 {
                for z in 30..=34 {
                    apron |= is_fluid_kind(f, get(x, 1, z), true);
                }
            }
            let mut lower = false;
            for x in 13..=20 {
                for z in 30..=34 {
                    lower |= is_fluid_kind(f, get(x, -1, z), true);
                }
            }
            apron && lower
        },
    )?;
    check(
        "flowing cell between two sources converted to a source",
        f.behaviours.fluid(get(33, 1, 28)).kind() == FluidKind::Water,
    )?;
    // Retention means an actual waterlogged block survives at the site
    // (ordinary water in the cell would not count), checked separately
    // from ordinary water having flowed through the site.
    check(
        "waterlogged blocks kept their water at the waterlogged site",
        (-6..=6)
            .map(|x| (-3..=3).filter(|&z| f.is_waterlogged(get(x, 1, z))).count())
            .sum::<usize>()
            >= 3,
    )?;
    check(
        "ordinary water flowed through the waterlogged site",
        (-7..=7).any(|x| is_fluid_kind(f, get(x, 1, 0), true)),
    )?;
    check("slope water reached the bottom floor", {
        let mut ok = false;
        for x in 38..=44 {
            for z in -2..=2 {
                ok |= is_fluid_kind(f, get(x, 1, z), true);
            }
        }
        ok
    })?;
    Ok(())
}

struct Repeat {
    setup_ns: f64,
    scheduled_ns_per_tick: f64,
    lava_random_ns_per_tick: f64,
    loop_ns_per_tick: f64,
    hash_ns: f64,
    hash: String,
    summary: serde_json::Value,
    geometry: serde_json::Value,
}

fn run_repeat(
    f: &Fixture,
    seed: i64,
    tick_count: usize,
    check_sanity: bool,
) -> Result<Repeat, Error> {
    let t0 = Instant::now();
    let mut built = build(f, seed)?;
    let geometry = built.geometry.clone();
    let setup_ns = t0.elapsed().as_secs_f64() * 1e9;

    let mut scheduled_ns = 0.0f64;
    let mut lava_ns = 0.0f64;
    let loop_start = Instant::now();
    for _ in 0..tick_count {
        built.level.time += 1;
        let t = Instant::now();
        built.ticks.begin_handling_tick();
        f.behaviours
            .tick_scheduled(&mut built.level, &mut built.ticks);
        built.ticks.end_handling_tick();
        scheduled_ns += t.elapsed().as_secs_f64() * 1e9;
        let t = Instant::now();
        for &pos in &built.lava_positions {
            f.behaviours
                .random_tick(&mut built.level, &mut built.ticks, pos);
        }
        lava_ns += t.elapsed().as_secs_f64() * 1e9;
    }
    let loop_ns = loop_start.elapsed().as_secs_f64() * 1e9;
    if check_sanity {
        sanity(f, &built.level, tick_count)?;
    }
    let t = Instant::now();
    let (hash, summary) = end_hash(f, &built);
    let hash_ns = t.elapsed().as_secs_f64() * 1e9;
    if summary["cells_outside_scan"].as_u64() != Some(0) {
        return Err(format!(
            "fluid spread escaped the scan bounds at {:?}",
            summary["outside_sample"]
        )
        .into());
    }
    Ok(Repeat {
        setup_ns,
        scheduled_ns_per_tick: scheduled_ns / tick_count as f64,
        lava_random_ns_per_tick: lava_ns / tick_count as f64,
        loop_ns_per_tick: loop_ns / tick_count as f64,
        hash_ns,
        hash,
        summary,
        geometry,
    })
}

fn resources_root(arg: Option<PathBuf>) -> PathBuf {
    arg.or_else(|| std::env::var_os("HORIZON_TEST_RESOURCES").map(PathBuf::from))
        .or_else(|| std::env::var_os("HORIZON_RESOURCES").map(PathBuf::from))
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        })
}

fn main() -> Result<(), Error> {
    let mut root_arg: Option<PathBuf> = None;
    let mut as_json = false;
    let mut small = false;
    let mut repeats: Option<usize> = None;
    let mut ticks_arg: Option<usize> = None;
    let mut seed = DEFAULT_SEED;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => as_json = true,
            "--small" => small = true,
            "--repeats" => {
                repeats = Some(
                    args.next()
                        .and_then(|a| a.parse().ok())
                        .filter(|&n| n > 0)
                        .expect("--repeats requires a positive integer"),
                )
            }
            "--ticks" => {
                ticks_arg = Some(
                    args.next()
                        .and_then(|a| a.parse().ok())
                        .filter(|&n| n > 0)
                        .expect("--ticks requires a positive integer"),
                )
            }
            "--seed" => {
                seed = args
                    .next()
                    .and_then(|a| a.parse().ok())
                    .expect("--seed requires an integer");
            }
            "--help" | "-h" => {
                println!(
                    "Usage: fluids_bench [ROOT] [--json] [--repeats N] [--ticks N] \
                     [--seed S] [--small]"
                );
                return Ok(());
            }
            _ if arg.starts_with("--") => return Err(format!("unknown argument {arg}").into()),
            _ if root_arg.is_none() => root_arg = Some(PathBuf::from(arg)),
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }
    let repeats = repeats.unwrap_or(if small { 1 } else { 3 });
    let tick_count = ticks_arg.unwrap_or(if small { 90 } else { 300 });

    let root = resources_root(root_arg);
    let needed = root.join("block-behaviours.json");
    if !needed.exists() {
        return Err(format!(
            "prepared resources missing: {} (pass ROOT, set HORIZON_TEST_RESOURCES, \
             or prepare the client resources in this checkout)",
            needed.display()
        )
        .into());
    }
    let registry = load_registry(&root)?;
    let behaviours = Behaviours::load(&registry, &root)?;
    let fixture = Fixture {
        registry,
        behaviours,
    };

    // One unreported warmup in full mode (allocator and code paths), kept in
    // the hash-agreement set in both modes.
    let mut runs: Vec<Repeat> = Vec::new();
    if !small {
        runs.push(run_repeat(&fixture, seed, tick_count, true)?);
    }
    for _ in 0..repeats {
        runs.push(run_repeat(
            &fixture,
            seed,
            tick_count,
            !small || tick_count >= 90,
        )?);
    }
    let measured = &runs[if small { 0 } else { 1 }..];
    let hashes: Vec<&str> = runs.iter().map(|r| r.hash.as_str()).collect();
    let agreed =
        hashes.iter().all(|h| *h == hashes[0]) && runs.iter().all(|r| r.summary == runs[0].summary);

    let geometry = runs[0].geometry.clone();
    let collect = |pick: fn(&Repeat) -> f64| pick_samples(measured, pick);
    let phases = json!({
        "setup_ns_per_repeat": bench_support::stats(&collect(|r| r.setup_ns)),
        "tick_scheduled_ns_per_tick": bench_support::stats(&collect(|r| r.scheduled_ns_per_tick)),
        "lava_random_tick_ns_per_tick": bench_support::stats(&collect(|r| r.lava_random_ns_per_tick)),
        "tick_loop_ns_per_tick": bench_support::stats(&collect(|r| r.loop_ns_per_tick)),
        "end_hash_ns_per_repeat": bench_support::stats(&collect(|r| r.hash_ns)),
    });
    let report = json!({
        "benchmark": "fluids_bench",
        "mode": if small { "small" } else { "full" },
        "seed": seed,
        "ticks_per_repeat": tick_count,
        "repeats": repeats,
        "warmup_repeats": if small { 0 } else { 1 },
        "geometry": geometry,
        "end_state_hash": hashes[0],
        "hashes_agree": agreed,
        "summary": runs[0].summary,
        "phases": phases,
    });
    if as_json {
        println!("{report}");
    } else {
        println!(
            "fluids ({} ticks/repeat, {} measured repeats, hash {}):",
            report["ticks_per_repeat"], report["repeats"], runs[0].hash
        );
        for (label, key) in [
            ("setup", "setup_ns_per_repeat"),
            ("tick_scheduled", "tick_scheduled_ns_per_tick"),
            ("lava_random_tick", "lava_random_tick_ns_per_tick"),
            ("tick_loop", "tick_loop_ns_per_tick"),
            ("end_hash", "end_hash_ns_per_repeat"),
        ] {
            let s = &report["phases"][key];
            let unit = if key.contains("per_tick") {
                "ns/tick"
            } else {
                "ns/repeat"
            };
            println!(
                "  {label}: median {:.2} {unit}, MAD {:.2}, MAD/median {:.2}%",
                s["median"].as_f64().unwrap(),
                s["mad"].as_f64().unwrap(),
                s["mad_over_median"].as_f64().unwrap_or(0.0) * 100.0,
            );
        }
        println!("  summary: {}", runs[0].summary);
    }
    if !agreed {
        eprintln!("fluids_bench: end-state hashes or counts differ across repeats: {hashes:?}");
        std::process::exit(1);
    }
    Ok(())
}

fn pick_samples(runs: &[Repeat], pick: fn(&Repeat) -> f64) -> Vec<f64> {
    runs.iter().map(pick).collect()
}
