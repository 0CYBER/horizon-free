//! Sky and block light for one chunk, flood-filled over its 3x3 neighbourhood
//! with vanilla's `LightEngine` rules:
//! - light entering a block loses `max(1, getLightDampening)` (`getOpacity`);
//! - it cannot cross a face where the two blocks' occlusion faces together
//!   cover the whole square (`shapeOccludes`, using `getFaceOcclusionShape`
//!   only for states with `canOcclude && useShapeForLightOcclusion`), which is
//!   what makes slabs, stairs, snow layers etc. block light directionally;
//! - sky sources run down each column to the first occluded edge
//!   (`ChunkSkyLightSources.isEdgeOccluded`: dampening != 0 or the faces
//!   between the two blocks occlude).
//!
//! The final values of vanilla's queue-based engine are the maximum over all
//! paths, so a flood fill to the fixed point reproduces them. Light travels at
//! most 15 blocks, so the 48-wide region determines the centre exactly.
//! `relight_block` applies vanilla's incremental decrease/increase passes
//! directly to resident chunks after a block change.
use crate::fast_hash::{FxHashMap, FxHashSet};
use crate::{
    blocks::BlockFacts,
    chunk::{Chunk, ColumnLayout, FullLight, Light, NibbleRows, Section, index},
};
use horizon_core::geometry::{Direction, ShapeOp, VoxelShape};
use horizon_world::registry::{BlockRegistry, BlockStateId};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    path::Path,
    sync::Arc,
};

mod face_cover;

const W: usize = 48;
/// Face ID 0: empty occlusion face; 1: the full square.
const EMPTY: u16 = 0;
const FULL: u16 = 1;
/// `LightTables::info`'s bit for a state whose block declares `dynamic_light`, above the emission
/// so its cells take the emitting path: they emit their chunk's stored answer
/// (`Chunk::dynamic_emission`), or the state's own light without one.
const DYNAMIC: u32 = 1 << 20;
/// The most cell configurations the 12 bits of a cell's type hold.
const MAX_TYPES: usize = 1 << 12;

#[derive(Clone, Copy)]
struct Cell {
    dampening: u8,
    emission: u8,
    /// The block declares `dynamic_light` (`hasDynamicLightEmission`).
    dynamic: bool,
    /// Any face is non-empty (`!isEmptyShape`), so edges need the face table.
    shaped: bool,
    faces: [u16; 6],
}
pub struct LightTables {
    cells: Vec<Cell>,
    /// `faceShapeOccludes(a, b)` for every pair of distinct face shapes.
    occludes: Vec<bool>,
    faces: usize,
    /// Number of distinct `(shaped, faces)` configurations.
    types: usize,
    /// Per state: `emission << 16 | type << 4 | dampening`, and [`DYNAMIC`]. The low 16 bits are
    /// what `light_chunk` stores per cell, so a cell costs 2 bytes and the
    /// flood fill never reads the (large) `cells` table.
    info: Vec<u32>,
    /// `blocked(type_a, type_b, direction)` as a bit per direction.
    block_masks: Vec<u8>,
    /// Any state is [`Cell::dynamic`]: without one, no chunk waits to be asked.
    dynamic: bool,
}
impl LightTables {
    /// Dampening and emission only: every occlusion face is empty.
    pub fn new(facts: &BlockFacts) -> Self {
        let mut tables = Self {
            cells: facts
                .states
                .iter()
                .map(|s| Cell {
                    dampening: s.dampening.min(15),
                    emission: s.emission.min(15),
                    dynamic: s.dynamic_light,
                    shaped: false,
                    faces: [EMPTY; 6],
                })
                .collect(),
            occludes: vec![false, true, true, true],
            faces: 2,
            types: 1,
            info: Vec::new(),
            block_masks: Vec::new(),
            dynamic: false,
        };
        tables.rebuild_cache();
        tables
    }
    /// Build the packed per-cell info and the per-configuration blocking masks
    /// used by `light_chunk`'s flood fill.
    fn rebuild_cache(&mut self) {
        let empty: (bool, [u16; 6]) = (false, [EMPTY; 6]);
        let mut by_config: HashMap<(bool, [u16; 6]), u16> = HashMap::new();
        by_config.insert(empty, 0);
        let mut configs: Vec<(bool, [u16; 6])> = vec![empty];
        let mut info = vec![0u32; self.cells.len()];
        let mut left_out = 0;
        for (id, cell) in self.cells.iter().enumerate() {
            let ty = *by_config
                .entry((cell.shaped, cell.faces))
                .or_insert_with(|| {
                    if configs.len() == MAX_TYPES {
                        // No number is left for it: its faces hold back no light.
                        left_out += 1;
                        return 0;
                    }
                    configs.push((cell.shaped, cell.faces));
                    (configs.len() - 1) as u16
                });
            let packed = u32::from(ty) << 4 | u32::from(cell.dampening.min(15));
            let dynamic = if cell.dynamic { DYNAMIC } else { 0 };
            info[id] = dynamic | u32::from(cell.emission.min(15)) << 16 | packed;
        }
        let types = configs.len();
        log::info!("light tables: {types} of {MAX_TYPES} cell configurations");
        if left_out > 0 {
            log::warn!(
                "light tables: {left_out} cell configurations past the {MAX_TYPES} there is room \
                 for; light passes through the faces of their blocks"
            );
        }
        // The region `light_chunk` floods over is filled with 0, and every air
        // cell of a section writes `info` of state 0 over it (`states_of`).
        debug_assert_eq!(info[0], 0, "state 0 (air) must hold no light info");
        let mut block_masks = vec![0u8; types * types];
        for a in 0..types {
            for b in 0..types {
                let (shaped_a, faces_a) = configs[a];
                let (shaped_b, faces_b) = configs[b];
                // `blocked`: an unshaped pair covers no face; otherwise the two
                // face shapes are compared through the `occludes` table.
                if !shaped_a && !shaped_b {
                    continue;
                }
                let mut mask = 0u8;
                for d in 0..6 {
                    if self.occludes[faces_a[d] as usize * self.faces + faces_b[d ^ 1] as usize] {
                        mask |= 1 << d;
                    }
                }
                block_masks[a * types + b] = mask;
            }
        }
        self.types = types;
        self.dynamic = self.cells.iter().any(|c| c.dynamic);
        self.info = info;
        self.block_masks = block_masks;
    }
    /// Full tables with the vanilla occlusion shapes from `occlusion.nbt`.
    pub fn load(root: &Path, registry: &BlockRegistry, facts: &BlockFacts) -> crate::Result<Self> {
        let occlusion = crate::models::load_occlusion(root, registry)?;
        Self::load_with_occlusion(&occlusion, facts)
    }
    /// [`Self::load`] with `occlusion` already read
    /// ([`crate::models::load_occlusion`]): the face visibility loaded beside
    /// these tables reads the same `occlusion.nbt`.
    pub fn load_with_occlusion(
        occlusion: &horizon_world::collision::CachedCollisionRegistry,
        facts: &BlockFacts,
    ) -> crate::Result<Self> {
        let mut tables = Self::new(facts);
        let block = VoxelShape::block();
        let mut shapes: Vec<VoxelShape> = vec![VoxelShape::empty(), block.clone()];
        let mut by_geometry: HashMap<Vec<u64>, u16> = HashMap::new();
        let mut by_shape: HashMap<*const VoxelShape, [u16; 6]> = HashMap::new();
        for (id, cell) in tables.cells.iter_mut().enumerate() {
            let state = &facts.states[id];
            // LightEngine.isEmptyShape: !canOcclude || !useShapeForLightOcclusion.
            if !state.can_occlude || !state.shape_occlusion {
                continue;
            }
            let Some(shape) = occlusion.cached_shape(BlockStateId(id as u32))? else {
                continue;
            };
            if shape.is_empty() {
                continue;
            }
            let faces = if let Some(faces) = by_shape.get(&std::ptr::from_ref(shape)) {
                *faces
            } else {
                let mut faces = [FULL; 6];
                // BlockState.initCache: solidRender shapes use the full faces.
                if shape.join_is_not_empty(&block, ShapeOp::XOR)? {
                    for direction in Direction::ALL {
                        let face = shape.face_shape(direction)?;
                        faces[direction as usize] = if face.is_empty() {
                            EMPTY
                        } else if face.same_identity(&block) {
                            FULL
                        } else {
                            let key: Vec<u64> = face
                                .boxes()
                                .iter()
                                .flat_map(|b| {
                                    b.min_position()
                                        .components()
                                        .into_iter()
                                        .chain(b.max_position().components())
                                })
                                .map(f64::to_bits)
                                .collect();
                            *by_geometry.entry(key).or_insert_with(|| {
                                shapes.push(face.clone());
                                (shapes.len() - 1) as u16
                            })
                        };
                    }
                }
                by_shape.insert(std::ptr::from_ref(shape), faces);
                faces
            };
            cell.faces = faces;
            cell.shaped = faces.iter().any(|f| *f != EMPTY);
        }
        let n = shapes.len();
        // Shapes.faceShapeOccludes: the two faces' union covers the whole square.
        tables.occludes = face_cover::table(&shapes, tables.cells.iter().map(|cell| cell.faces))?;
        tables.faces = n;
        tables.rebuild_cache();
        Ok(tables)
    }
    /// Assembled tables (tests and benchmarks).
    #[cfg(test)]
    fn from_parts(cells: Vec<Cell>, occludes: Vec<bool>, faces: usize) -> Self {
        let mut tables = Self {
            cells,
            occludes,
            faces,
            types: 0,
            info: Vec::new(),
            block_masks: Vec::new(),
            dynamic: false,
        };
        tables.rebuild_cache();
        tables
    }
    /// `info`'s low 16 bits for `state`: the packed cell `light_chunk` stores.
    #[inline(always)]
    fn packed_of(&self, state: usize) -> u16 {
        self.info[state] as u16
    }
    /// `LightEngine.shapeOccludes(from, to, direction)`.
    #[cfg(test)]
    #[inline]
    fn blocked(&self, from: usize, to: usize, direction: usize) -> bool {
        let (a, b) = (&self.cells[from], &self.cells[to]);
        if !a.shaped && !b.shaped {
            return false;
        }
        let fa = a.faces[direction] as usize;
        let fb = b.faces[direction ^ 1] as usize;
        self.occludes[fa * self.faces + fb]
    }
    /// `blocked` for two packed cells (`type << 4 | dampening`).
    #[inline]
    fn packed_blocked(&self, a: u16, b: u16, direction: usize) -> bool {
        self.block_masks[(a >> 4) as usize * self.types + (b >> 4) as usize] & (1 << direction) != 0
    }
    /// `ChunkSkyLightSources.isEdgeOccluded(top, bottom)`.
    #[cfg(test)]
    #[inline]
    fn edge_occluded(&self, top: usize, bottom: usize) -> bool {
        self.cells[bottom].dampening != 0 || self.blocked(top, bottom, Direction::Down as usize)
    }
    /// `edge_occluded` for two packed cells.
    #[inline]
    fn packed_edge_occluded(&self, top: u16, bottom: u16) -> bool {
        bottom & 0xF != 0
            || ((top | bottom) >= 16 && self.packed_blocked(top, bottom, Direction::Down as usize))
    }
    pub fn emission(&self, state: u32) -> u8 {
        self.cells[state as usize].emission
    }
    pub fn dampening(&self, state: u32) -> u8 {
        self.cells[state as usize].dampening
    }
    /// Whether a state change can change light (`hasDifferentLightProperties`). A
    /// `dynamic_light` state always can, even set to itself: its cell's answer may have changed.
    pub fn differs(&self, old: u32, new: u32) -> bool {
        let (a, b) = (&self.cells[old as usize], &self.cells[new as usize]);
        a.dynamic
            || b.dynamic
            || (old != new
                && (a.dampening != b.dampening || a.emission != b.emission || a.shaped || b.shaped))
    }
    /// Whether any block declares `dynamic_light`: without one, nothing is ever asked.
    pub fn any_dynamic(&self) -> bool {
        self.dynamic
    }
    /// Whether the block of `state` declares `dynamic_light` (`hasDynamicLightEmission`).
    pub fn is_dynamic(&self, state: u32) -> bool {
        self.cells.get(state as usize).is_some_and(|c| c.dynamic)
    }
    /// Whether the section may hold a `dynamic_light` state: one look at its palette (one of the
    /// global palette may hold any).
    fn section_holds_dynamic(&self, section: &Section) -> bool {
        self.dynamic
            && (section.blocks.is_global() || section.blocks.maybe_has(|v| self.is_dynamic(v)))
    }
    /// Whether the chunk may hold a `dynamic_light` state, whose cells the game asks before the
    /// light engine reads the chunk (`Chunk::dynamic_pending`).
    pub fn holds_dynamic(&self, chunk: &Chunk) -> bool {
        self.dynamic && chunk.sections.iter().any(|s| self.section_holds_dynamic(s))
    }
    /// The cells of `chunk`'s sections that `wanted` takes (by section index) holding a
    /// `dynamic_light` state, with their [`Chunk::dynamic_emission`] key and world position:
    /// those the game asks.
    pub fn dynamic_cells(
        &self,
        chunk: &Chunk,
        wanted: impl Fn(usize) -> bool,
    ) -> Vec<(u32, [i32; 3], u32)> {
        let mut cells = Vec::new();
        for (s, section) in chunk.sections.iter().enumerate() {
            if !wanted(s) || !self.section_holds_dynamic(section) {
                continue;
            }
            for i in 0..4096 {
                let state = section.get(i);
                if self.is_dynamic(state) {
                    let cell = (s as u32) << 12 | i as u32;
                    let pos = [
                        chunk.x * 16 + (i & 15) as i32,
                        chunk.min_y() + (cell >> 8) as i32,
                        chunk.z * 16 + (i >> 4 & 15) as i32,
                    ];
                    cells.push((cell, pos, state));
                }
            }
        }
        cells
    }
}

mod chunk_light;
mod layers;
mod relight;
mod scratch;

pub(crate) use chunk_light::light_chunks_with_scratch;
#[cfg(test)]
use chunk_light::{At, light_chunk_with_scratch, pack_lighting, states_of};
pub use chunk_light::{apply_lighting, apply_relighting, light_chunk};
use chunk_light::{nibble, section_needs_compact};
#[cfg(test)]
use layers::light_exact_eq;
pub use layers::{light_from_layers, update_light_layers};
pub use relight::{LightChanges, LightWorld, beside_unlit, relight};
use relight::{Pos, Slot};
pub use scratch::release_scratch;
use scratch::*;
pub(crate) use scratch::{LightScratch, with_scratch};

#[cfg(test)]
pub(crate) mod tests {
    include!("light/tests/mod.rs");

    #[test]
    #[ignore = "microbenchmark; run with --ignored --nocapture"]
    fn benchmark_worker_light_results() {
        use std::{hint::black_box, time::Instant};
        let mut fixture = Chunk::empty(0, 0);
        for (si, s) in fixture.sections.iter_mut().enumerate() {
            let section = Arc::make_mut(s);
            for i in 0..4096 {
                section.set(i, ((i + si) % 16) as u32);
            }
            for i in 0..64 {
                section.biomes.set(i, (i % 4) as u32);
            }
            section.light = Light::full(&[0x87; 4096]);
        }
        let h = HEIGHT as usize;
        let sky: Vec<_> = (0..W * W * h).map(|i| (i % 16) as u8).collect();
        let block: Vec<_> = (0..W * W * h).map(|i| ((i / 16) % 16) as u8).collect();
        let packed: Vec<_> = sky.iter().zip(&block).map(|(s, b)| s << 4 | b).collect();
        let mut old = fixture.clone();
        let mut new = fixture.clone();
        baseline_apply(&mut old, baseline_pack(&fixture, h, &sky, &block));
        apply_lighting(
            &mut new,
            pack_lighting(SECTIONS, h, &packed, true, W, 16 * W + 16),
        );
        for (a, b) in old.sections.iter().zip(&new.sections) {
            for i in 0..4096 {
                assert_eq!(a.light(i), b.light(i));
                assert_eq!(a.get(i), b.get(i));
            }
            for i in 0..64 {
                assert_eq!(a.biomes.get(i), b.biomes.get(i));
            }
        }
        for shared in [false, true] {
            let mut times = [Vec::new(), Vec::new()];
            for round in 0..11 {
                for optimized in [round % 2 == 0, round % 2 != 0] {
                    let mut current = fixture.clone();
                    let held = shared.then(|| current.clone());
                    // Warm up and detach for the uniquely-owned scenario.
                    apply_lighting(
                        &mut current,
                        pack_lighting(SECTIONS, h, &packed, true, W, 16 * W + 16),
                    );
                    let started = Instant::now();
                    for _ in 0..500 {
                        let retained = shared.then(|| current.clone());
                        if optimized {
                            apply_lighting(
                                black_box(&mut current),
                                pack_lighting(
                                    SECTIONS,
                                    h,
                                    black_box(&packed),
                                    true,
                                    W,
                                    16 * W + 16,
                                ),
                            );
                        } else {
                            baseline_apply(
                                black_box(&mut current),
                                baseline_pack(
                                    black_box(&fixture),
                                    h,
                                    black_box(&sky),
                                    black_box(&block),
                                ),
                            );
                        }
                        black_box(retained);
                        black_box(&current);
                    }
                    if round > 0 {
                        times[usize::from(optimized)]
                            .push(started.elapsed().as_secs_f64() * 1e6 / 500.0);
                    }
                    black_box(held);
                }
            }
            for values in &mut times {
                values.sort_by(f64::total_cmp);
            }
            println!(
                "pack+apply shared={shared}: baseline {:.3} us optimized {:.3} us speedup {:.2}x",
                times[0][5],
                times[1][5],
                times[0][5] / times[1][5]
            );
        }
        let payload: usize = fixture.sections.iter().map(|s| s.heap_bytes()).sum();
        println!(
            "fixture heap payload {payload} bytes; old worker clones it plus 24 section Arcs; old application clones current payload and 98304 returned light bytes. New worker clones zero section payload; new application clones current payload only when shared."
        );
    }

    #[test]
    #[ignore = "benchmark"]
    fn benchmark_light_chunk() {
        use std::time::Instant;
        let t = tables();
        let layout = ColumnLayout::VANILLA;
        let mut chunks = Vec::new();
        for cz in -1..=1 {
            for cx in -1..=1 {
                let mut c = Chunk::with_layout(cx, cz, layout);
                for y in layout.min_y()..64 {
                    for i in 0..256 {
                        c.set(i & 15, y, i >> 4, STONE);
                    }
                }
                for x in 2..14 {
                    for z in 2..14 {
                        c.set(x, 64, z, SLAB);
                    }
                }
                c.set(8, 65, 8, TORCH);
                c.set(4, 30, 4, TORCH);
                chunks.push(c);
            }
        }
        let region = [
            [Some(&chunks[0]), Some(&chunks[1]), Some(&chunks[2])],
            [Some(&chunks[3]), Some(&chunks[4]), Some(&chunks[5])],
            [Some(&chunks[6]), Some(&chunks[7]), Some(&chunks[8])],
        ];

        for _ in 0..5 {
            let _ = light_chunk(&region, &t, true);
        }

        let start = Instant::now();
        let iters = 200;
        for _ in 0..iters {
            let _ = std::hint::black_box(light_chunk(std::hint::black_box(&region), &t, true));
        }
        let elapsed = start.elapsed();
        println!(
            "benchmark_light_chunk: {:?} total, {:.2} µs/chunk",
            elapsed,
            elapsed.as_micros() as f64 / iters as f64
        );
    }
}
