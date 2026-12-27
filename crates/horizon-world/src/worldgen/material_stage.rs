//! Surface-stage column traversal and pre-lighting chunk writes.
use super::{
    DecodeError,
    anchor::WorldGenerationContext,
    carving::CarvingBlocks,
    material_condition::{
        BandRule, CompiledSurfaceRule, MaterialConditions, MaterialDensitySources, MaterialRule,
        MaterialRuleError, MaterialSurfaceQueries,
    },
    material_extensions::{ExtensionError, MaterialColumn, MaterialExtensions, NoiseCellView},
    terrain::{ColumnBounds, TerrainAquifer, TerrainBlockStates, TerrainChunk, TerrainError},
};
use crate::{
    heightmap::{HeightmapState, HeightmapType},
    registry::BlockStateId,
};
use horizon_core::{
    carving::CarvingMask,
    density::{DensitySampler, SamplerContext},
    noise::DensityVolume,
    position::BlockPos,
    random::RandomSource,
};
use std::{cell::RefCell, sync::Arc};

mod marks;
use marks::{Marked, Marks};

thread_local! {
    /// Reusable per-column block cache avoiding a 1.5 KiB Vec allocation per chunk.
    static COLUMN_CACHE: RefCell<ColumnCache> = RefCell::new(ColumnCache::default());
}

pub(crate) fn release_scratch() {
    let _ = COLUMN_CACHE.try_with(|slot| {
        if let Ok(mut guard) = slot.try_borrow_mut() {
            *guard = ColumnCache::default();
        }
    });
    let _ = DENSITY_CACHE.try_with(|slot| {
        if let Ok(mut guard) = slot.try_borrow_mut() {
            *guard = Vec::new();
        }
    });
}

pub struct SurfaceInputs<'a, R: RandomSource, S: MaterialSurfaceQueries> {
    pub generation: WorldGenerationContext,
    pub noise_volume: DensityVolume,
    pub root: R::Positional,
    pub surface: S,
    pub preliminary_surface: Arc<dyn DensitySampler>,
    pub density_context: &'a mut SamplerContext,
    /// Inclusive generation write bounds, contained within the chunk.
    pub write_min_y: i32,
    pub write_max_y: i32,
}
pub struct TopMaterialInputs<'a, R: RandomSource, S: MaterialSurfaceQueries> {
    pub generation: WorldGenerationContext,
    pub root: R::Positional,
    pub surface: S,
    pub preliminary_surface: Arc<dyn DensitySampler>,
    pub density_context: &'a mut SamplerContext,
}
#[derive(Debug)]
pub enum SurfaceError {
    Terrain(TerrainError),
    Rule(MaterialRuleError),
    Decode(DecodeError),
    InvalidBounds,
    InvalidVolume,
    IterationLimit,
}
impl std::fmt::Display for SurfaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for SurfaceError {}
impl From<TerrainError> for SurfaceError {
    fn from(e: TerrainError) -> Self {
        Self::Terrain(e)
    }
}
impl From<crate::worldgen::aquifer::AquiferError> for SurfaceError {
    fn from(e: crate::worldgen::aquifer::AquiferError) -> Self {
        Self::Terrain(TerrainError::from(e))
    }
}
impl From<MaterialRuleError> for SurfaceError {
    fn from(e: MaterialRuleError) -> Self {
        Self::Rule(e)
    }
}
impl From<DecodeError> for SurfaceError {
    fn from(e: DecodeError) -> Self {
        Self::Decode(e)
    }
}
impl From<ExtensionError<SurfaceError>> for SurfaceError {
    fn from(e: ExtensionError<SurfaceError>) -> Self {
        match e {
            ExtensionError::Column(e) => e,
            ExtensionError::IterationLimit => Self::IterationLimit,
        }
    }
}

/// What the surface walk tells blocks apart by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockKind {
    Air,
    Fluid,
    Solid,
}
impl BlockKind {
    fn of<B: TerrainBlockStates>(chunk: &TerrainChunk<'_, B>, state: BlockStateId) -> Self {
        Self::from_properties(chunk.block_properties(state))
    }
    fn from_properties(properties: impl HeightmapState) -> Self {
        if properties.is_air() {
            Self::Air
        } else if properties.has_fluid() {
            Self::Fluid
        } else {
            Self::Solid
        }
    }
}
/// One column's resolved blocks and their kinds, refilled per column and
/// kept across columns.
#[derive(Default)]
struct ColumnCache {
    states: Vec<BlockStateId>,
    kinds: Vec<BlockKind>,
}
struct Column<'a, 'r, B: TerrainBlockStates> {
    chunk: &'a mut TerrainChunk<'r, B>,
    x: i32,
    z: i32,
    min: i32,
    max: i32,
    /// Blocks `low..=high`, updated by `set_block`. The surface walk reads a
    /// column twice (top to bottom, then the stone-depth look-behind); the
    /// palette decode and property lookup are paid once per block.
    cache: &'a mut ColumnCache,
    low: i32,
    high: i32,
    /// This column's `TerrainChunk::worldgen_column_bounds`: most writes are
    /// far below the heightmaps and need no update.
    bounds: Option<ColumnBounds>,
    /// Lowest y at which a block change can move `WorldSurfaceWg` (`top - 1`).
    top_watch: i32,
    wrote_top: bool,
}
impl<'a, 'r, B: TerrainBlockStates> Column<'a, 'r, B> {
    fn new(
        chunk: &'a mut TerrainChunk<'r, B>,
        x: i32,
        z: i32,
        min: i32,
        max: i32,
        top: i32,
        cache: &'a mut ColumnCache,
    ) -> Self {
        let chunk_min = chunk.min_y();
        let chunk_max = chunk_min.wrapping_add(chunk.height()).wrapping_sub(1);
        let high = top.min(chunk_max);
        let low = min.max(chunk_min);
        cache.states.clear();
        cache.kinds.clear();
        if high >= low {
            let count = (high - low + 1) as usize;
            cache.states.reserve(count);
            cache.kinds.reserve(count);
            // An all-air or one-state section part comes as one run, and runs
            // of one state share a kind lookup.
            let blocks: &TerrainChunk<'r, B> = chunk;
            let mut last = None;
            blocks.column_runs(x, z, low, high, |state, run| {
                let kind = match last {
                    Some((seen, kind)) if seen == state => kind,
                    _ => {
                        let kind = BlockKind::of(blocks, state);
                        last = Some((state, kind));
                        kind
                    }
                };
                cache.states.extend(std::iter::repeat_n(state, run));
                cache.kinds.extend(std::iter::repeat_n(kind, run));
            });
        }
        let bounds = chunk.worldgen_column_bounds(x, z);
        Self {
            chunk,
            x,
            z,
            min,
            max,
            cache,
            low,
            high,
            bounds,
            top_watch: top.wrapping_sub(1),
            wrote_top: false,
        }
    }
    fn cache_index(&self, y: i32) -> Option<usize> {
        (y >= self.low && y <= self.high).then(|| (y - self.low) as usize)
    }
    fn kind(&self, y: i32) -> BlockKind {
        match self.cache_index(y) {
            Some(index) => self.cache.kinds[index],
            None => BlockKind::of(self.chunk, self.chunk.block(self.x, y, self.z)),
        }
    }
    /// Whether `state` may be written at a whole run at once (`fill_opaque`):
    /// it is opaque for every heightmap the current stage keeps, and carries
    /// no fluid, so `set_block` would have marked no post-processing block.
    /// The column's bounds must be known: a missing map takes the single-block
    /// path, which primes it.
    fn fills_runs(&self, state: BlockStateId) -> bool {
        self.bounds.is_some() && self.chunk.stage_heightmaps_opaque(state)
    }
    /// Write `state` at every y in `low..=high`, high first, all of them solid
    /// blocks of this column: the top block takes the single-block path, the
    /// run below it the section fill.
    ///
    /// `state` is opaque, so `Heightmap::update` can only raise a map, at the
    /// y written: the top write raises it once and every lower y is then at or
    /// below `first_available - 2`, where the single-block path skips it. One
    /// update at the top therefore leaves the maps (and their bounds, which
    /// only follow a change) as a write per block leaves them.
    fn fill_opaque(
        &mut self,
        low: i32,
        high: i32,
        state: BlockStateId,
    ) -> Result<(), SurfaceError> {
        let high = high.min(self.max);
        let low = low.max(self.min);
        if high < low {
            return Ok(());
        }
        if !self.chunk.block_properties(state).has_fluid()
            && let (Some(lo), Some(hi)) = (self.cache_index(low), self.cache_index(high))
            && self.cache.states[lo..=hi].iter().all(|&s| s == state)
        {
            return Ok(());
        }
        if high >= self.top_watch {
            self.wrote_top = true;
        }
        self.set_block(high, state)?;
        if high > low {
            match self.bounds {
                // A missing map takes the single-block path, which primes it.
                None => {
                    for y in (low..high).rev() {
                        self.set_block(y, state)?;
                    }
                    return Ok(());
                }
                Some(_) => {
                    self.chunk
                        .fill_solid_run(self.x, high - 1, self.z, high - low, state)?;
                }
            }
        }
        if let (Some(lo), Some(hi)) = (self.cache_index(low), self.cache_index(high)) {
            let kind = BlockKind::of(self.chunk, state);
            self.cache.states[lo..=hi].fill(state);
            self.cache.kinds[lo..=hi].fill(kind);
        }
        Ok(())
    }
}
impl<B: TerrainBlockStates> MaterialColumn for Column<'_, '_, B> {
    type Error = SurfaceError;
    fn block(&mut self, y: i32) -> Result<BlockStateId, SurfaceError> {
        Ok(match self.cache_index(y) {
            Some(index) => self.cache.states[index],
            None => self.chunk.block(self.x, y, self.z),
        })
    }
    fn set_block(&mut self, y: i32, state: BlockStateId) -> Result<(), SurfaceError> {
        if y >= self.min && y <= self.max {
            let properties = self.chunk.block_properties(state);
            // Most of the Nether's rule writes netherrack over netherrack.
            if self.block(y)? != state {
                if y >= self.top_watch {
                    self.wrote_top = true;
                }
                self.chunk
                    .set_block_worldgen_column(self.x, y, self.z, state, &mut self.bounds)?;
                if let Some(index) = self.cache_index(y) {
                    self.cache.states[index] = state;
                    self.cache.kinds[index] = BlockKind::from_properties(properties);
                }
            }
            if properties.has_fluid() {
                self.chunk.mark_postprocessing(self.x, y, self.z);
            }
        }
        Ok(())
    }
    fn is_air(&self, state: BlockStateId) -> bool {
        self.chunk.block_properties(state).is_air()
    }
    fn same_block(&self, left: BlockStateId, right: BlockStateId) -> bool {
        self.chunk.same_block(left, right)
    }
    fn top_block_y(&mut self, min_y: i32, max_y: i32) -> Result<i32, SurfaceError> {
        for y in (min_y..=max_y).rev() {
            let state = self.block(y)?;
            if !self.is_air(state) {
                return Ok(y);
            }
        }
        Ok(min_y.wrapping_sub(1))
    }
}
fn first_available<B: TerrainBlockStates>(
    chunk: &mut TerrainChunk<'_, B>,
    x: i32,
    z: i32,
) -> Result<i32, SurfaceError> {
    if chunk.heightmap(HeightmapType::WorldSurfaceWg).is_none() {
        chunk.prime_heightmaps(&[HeightmapType::WorldSurfaceWg])?;
    }
    chunk
        .heightmap(HeightmapType::WorldSurfaceWg)
        .unwrap()
        .first_available(x, z)
        .map_err(TerrainError::from)
        .map_err(SurfaceError::from)
}

/// Apply a compiled top-material rule at one position with a worker the caller
/// built once. Carvers restore many cells per pass, so the rule is compiled and
/// the density bindings created once instead of per restored block.
pub(crate) fn top_material_cell<
    R: RandomSource,
    S: MaterialSurfaceQueries,
    B: TerrainBlockStates,
>(
    worker: &mut MaterialConditions<R, S>,
    chunk: &mut TerrainChunk<'_, B>,
    rule: usize,
    position: BlockPos,
    submerged: bool,
) -> Result<Option<BlockStateId>, SurfaceError> {
    let (lx, lz) = (position.x & 15, position.z & 15);
    let gx = first_available(chunk, (lx + 1).min(15), lz)?.wrapping_sub(first_available(
        chunk,
        (lx - 1).max(0),
        lz,
    )?);
    let gz = first_available(chunk, lx, (lz + 1).min(15))?.wrapping_sub(first_available(
        chunk,
        lx,
        (lz - 1).max(0),
    )?);
    worker.update_xz(position.x, position.z, gx, gz);
    worker.update_y(
        1,
        1,
        if submerged {
            position.y.wrapping_add(1)
        } else {
            i32::MIN
        },
        position.y,
    );
    worker.try_apply(rule, position).map_err(SurfaceError::from)
}

/// Evaluate the replacement surface under a carved block. Each call binds a
/// fresh one-cell material context, without restricting possible biomes, and
/// uses one stone block above/below. The caller applies the returned state.
/// Required heightmaps may be primed; block values are not changed here.
/// The caller's density context is retained on successful and failed evaluation.
pub fn top_material<R: RandomSource, S: MaterialSurfaceQueries, B: TerrainBlockStates>(
    chunk: &mut TerrainChunk<'_, B>,
    rule: MaterialRule,
    inputs: TopMaterialInputs<'_, R, S>,
    position: BlockPos,
    submerged: bool,
) -> Result<Option<BlockStateId>, SurfaceError> {
    let volume = DensityVolume::new([1; 3], [position.x, position.y, position.z], [1; 3])
        .map_err(|_| SurfaceError::InvalidVolume)?;
    let mut sources = MaterialDensitySources::new(
        inputs.surface,
        volume,
        inputs.preliminary_surface,
        SamplerContext::default(),
    )?;
    std::mem::swap(sources.sampler_context_mut(), inputs.density_context);
    let mut worker = MaterialConditions::<R, _>::with_possible_biomes(
        inputs.generation,
        inputs.root,
        sources,
        None,
    );
    let result = (|| {
        let rule = worker.add_rule(rule)?;
        top_material_cell(&mut worker, chunk, rule, position, submerged)
    })();
    let (_, mut context) = worker.into_surface().into_parts();
    std::mem::swap(&mut context, inputs.density_context);
    result
}

/// Build one chunk's surface in vanilla X/Z/descending-Y order. Required heightmaps
/// are updated during writes, so later columns observe earlier modifications.
/// Providers, rule roots, extensions and random settings must belong to one world.
/// Failures retain prior chunk writes and fluid postprocessing entries.
pub fn build_surface<R: RandomSource, S: MaterialSurfaceQueries, B: TerrainBlockStates>(
    chunk: &mut TerrainChunk<'_, B>,
    rule: MaterialRule,
    inputs: SurfaceInputs<'_, R, S>,
    extensions: &MaterialExtensions<R::Positional>,
) -> Result<(), SurfaceError>
where
    R::Positional: Clone,
{
    build_surface_shared(chunk, &rule, &mut None, inputs, extensions)
}
/// `build_surface` with the rule compiled once for the chunks `shared` serves
/// (`MaterialConditions::add_shared_rule`): one world's, one worker's.
pub fn build_surface_shared<R: RandomSource, S: MaterialSurfaceQueries, B: TerrainBlockStates>(
    chunk: &mut TerrainChunk<'_, B>,
    rule: &MaterialRule,
    shared: &mut Option<CompiledSurfaceRule<R>>,
    inputs: SurfaceInputs<'_, R, S>,
    extensions: &MaterialExtensions<R::Positional>,
) -> Result<(), SurfaceError>
where
    R::Positional: Clone,
{
    let min = chunk.min_y();
    let max = min + chunk.height() - 1;
    if inputs.write_min_y < min
        || inputs.write_max_y > max
        || inputs.write_min_y > inputs.write_max_y
    {
        return Err(SurfaceError::InvalidBounds);
    }
    let highest = chunk
        .highest_filled_section_index()
        .map_or(min - 1, |i| min + (i as i32) * 16 + 15);
    // The ore veins' densities are sampled over this volume, each over its
    // own vein's rows of it when one of them is first read
    // (`bind_density_rows`). Above the highest y a vein can place a block at,
    // no density is asked for. Cutting the volume's top keeps every value
    // below it (interpolation steps up from each cell's bottom).
    let top = highest.min(rule.ore_vein_top());
    let sizes = inputs.noise_volume.sizes();
    let origin = inputs.noise_volume.minimum();
    let height = top.wrapping_sub(origin[1]).wrapping_add(1).max(1);
    let expected = DensityVolume::new([sizes[0] as i32, height, sizes[2] as i32], origin, [1; 3])
        .map_err(|_| SurfaceError::InvalidVolume)?;
    let mut sources = MaterialDensitySources::new(
        inputs.surface,
        expected,
        inputs.preliminary_surface,
        SamplerContext::default(),
    )?;
    std::mem::swap(sources.sampler_context_mut(), inputs.density_context);
    let mut worker = MaterialConditions::<R, _>::new(inputs.generation, inputs.root, sources);
    let result = build_columns(
        chunk,
        rule,
        shared,
        &mut worker,
        extensions,
        inputs.write_min_y,
        inputs.write_max_y,
    );
    let (_, mut context) = worker.into_surface().into_parts();
    std::mem::swap(&mut context, inputs.density_context);
    result
}
/// Extension hooks only trigger in eroded_badlands and frozen_ocean/deep_frozen_ocean.
/// When the caller supplies a possible-biome bitset and numbers biomes, the
/// per-column biome lookup can be skipped if none of those three biomes can appear
/// in the 3x3 region. The lookup clones a name `Arc` every worker shares.
fn extensions_possible<R: RandomSource, S: MaterialSurfaceQueries>(
    worker: &MaterialConditions<R, S>,
) -> bool {
    match worker.possible_biome_ids() {
        Some(bits) => [
            "minecraft:eroded_badlands",
            "minecraft:frozen_ocean",
            "minecraft:deep_frozen_ocean",
        ]
        .into_iter()
        .any(|name| match worker.biome_index(name) {
            Some(Some(id)) => {
                let id = id as usize;
                bits.get(id / 64).is_some_and(|w| w & (1 << (id % 64)) != 0)
            }
            Some(None) => false,
            None => true,
        }),
        None => true,
    }
}
fn build_columns<R: RandomSource, S: MaterialSurfaceQueries, B: TerrainBlockStates>(
    chunk: &mut TerrainChunk<'_, B>,
    rule: &MaterialRule,
    shared: &mut Option<CompiledSurfaceRule<R>>,
    worker: &mut MaterialConditions<R, S>,
    extensions: &MaterialExtensions<R::Positional>,
    write_min_y: i32,
    write_max_y: i32,
) -> Result<(), SurfaceError>
where
    R::Positional: Clone,
{
    let min = chunk.min_y();
    let (mut variants, cached_slot) = worker.prepare_shared_surface(rule, shared)?;
    let cx = chunk.position().x.wrapping_shl(4);
    let cz = chunk.position().z.wrapping_shl(4);
    let check_extensions = extensions_possible(worker);
    let mut cache = COLUMN_CACHE
        .try_with(|slot| {
            slot.try_borrow_mut()
                .map(|mut guard| std::mem::take(&mut *guard))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = (|| -> Result<(), SurfaceError> {
        // Cache all 256 WorldSurfaceWg tops in a flat array and refresh only when
        // a column actually writes at or above its top (or runs an extension hook).
        let mut tops = [0i32; 256];
        for lx in 0..16 {
            for lz in 0..16 {
                tops[(lx as usize) * 16 + (lz as usize)] = first_available(chunk, lx, lz)?;
            }
        }
        for lx in 0..16 {
            for lz in 0..16 {
                let cell_idx = (lx as usize) * 16 + (lz as usize);
                let x = cx.wrapping_add(lx);
                let z = cz.wrapping_add(lz);
                let original_top = tops[cell_idx];
                let biome = if check_extensions {
                    let biome = worker
                        .biome_at(BlockPos::new(x, original_top, z))?
                        .ok_or(MaterialRuleError::MissingBiome)?;
                    if biome.as_ref() == "minecraft:eroded_badlands" {
                        let chunk_max = min.wrapping_add(chunk.height()).wrapping_sub(1);
                        extensions.eroded_badlands(
                            &mut Column::new(
                                chunk,
                                x,
                                z,
                                write_min_y,
                                write_max_y,
                                original_top,
                                &mut cache,
                            ),
                            x,
                            z,
                            min,
                            chunk_max,
                        )?;
                        tops[cell_idx] = first_available(chunk, lx, lz)?;
                    }
                    Some(biome)
                } else {
                    #[cfg(debug_assertions)]
                    if let Some(actual) = worker.biome_at(BlockPos::new(x, original_top, z))? {
                        debug_assert!(
                            !matches!(
                                actual.as_ref(),
                                "minecraft:eroded_badlands"
                                    | "minecraft:frozen_ocean"
                                    | "minecraft:deep_frozen_ocean"
                            ),
                            "possible_biome_ids skipped extension check for biome {actual}"
                        );
                        if let (Some(bits), Some(Some(id))) = (
                            worker.possible_biome_ids(),
                            worker.biome_index(actual.as_ref()),
                        ) {
                            let id = id as usize;
                            debug_assert!(
                                bits.get(id / 64).is_some_and(|w| w & (1 << (id % 64)) != 0),
                                "possible_biome_ids missing visible biome {actual} (id {id})"
                            );
                        }
                    }
                    None
                };
                let top = tops[cell_idx];
                let gx = tops[((lx + 1).min(15) as usize) * 16 + (lz as usize)]
                    .wrapping_sub(tops[((lx - 1).max(0) as usize) * 16 + (lz as usize)]);
                let gz = tops[(lx as usize) * 16 + ((lz + 1).min(15) as usize)]
                    .wrapping_sub(tops[(lx as usize) * 16 + ((lz - 1).max(0) as usize)]);
                worker.update_xz(x, z, gx, gz);
                let mut above = 0i32;
                let mut water = i32::MIN;
                let mut bottom = i32::MAX;
                let mut y = top;
                // The walk and its downward scans below only ever step y
                // toward `min` or a bound within the column, so they end
                // within a few chunk heights of iterations: no budget tick.
                // The walk descends, so the band only steps down.
                let mut band = variants.band(top);
                let mut band_low = variants.band_bounds(band)[0];
                // The column's minimum surface level, read once when first needed.
                let mut minimum = None;
                let mut column =
                    Column::new(chunk, x, z, write_min_y, write_max_y, top, &mut cache);
                while y >= min {
                    match column.kind(y) {
                        BlockKind::Air => {
                            above = 0;
                            water = i32::MIN;
                        }
                        BlockKind::Fluid => {
                            if water == i32::MIN {
                                water = y.wrapping_add(1);
                            }
                        }
                        BlockKind::Solid => {
                            if bottom >= y {
                                bottom = -32512; // DimensionType.MIN_Y << 4 for 26.3.
                                // The look-behind over the cached kinds finds
                                // the first non-solid below y in one slice
                                // scan; at and below the cache bottom the
                                // chunk fallback reads as `kind` did.
                                let mut below = y.wrapping_sub(1);
                                let start = column.cache_index(below);
                                if let Some(start) = start
                                    && let Some(idx) = column.cache.kinds[..=start]
                                        .iter()
                                        .rposition(|kind| *kind != BlockKind::Solid)
                                {
                                    bottom = column.low.wrapping_add(idx as i32).wrapping_add(1);
                                } else {
                                    if start.is_some() {
                                        below = column.low.wrapping_sub(1);
                                    }
                                    while below >= min - 1 {
                                        if column.kind(below) != BlockKind::Solid {
                                            bottom = below.wrapping_add(1);
                                            break;
                                        }
                                        below = below.wrapping_sub(1);
                                    }
                                }
                            }
                            above = above.wrapping_add(1);
                            if y >= write_min_y && y <= write_max_y {
                                let surface = variants.surface
                                    && y >= match minimum {
                                        Some(level) => level,
                                        None => *minimum.insert(worker.minimum_surface_level()?),
                                    };
                                while y < band_low {
                                    band -= 1;
                                    band_low = variants.band_bounds(band)[0];
                                }
                                // Where the rule gives no block, the block's context
                                // is not needed: each application sets its own first.
                                if let Some(band_rule) =
                                    worker.surface_variant(&mut variants, band, surface)
                                {
                                    worker.update_y(
                                        above,
                                        y.wrapping_sub(bottom).wrapping_add(1),
                                        water,
                                        y,
                                    );
                                    // A run of blocks the rule gives one state where
                                    // none of its ore veins places one is written
                                    // through the section fill, down to the first y
                                    // where a vein can place a block, the band's
                                    // bottom or the write bounds.
                                    if let BandRule::Fill(_, index) = band_rule {
                                        let fill = variants.fill(index);
                                        if column.fills_runs(fill.block)
                                            && (fill.vein_count == 0
                                                || worker
                                                    .veins_miss(fill, BlockPos::new(x, y, z))?)
                                        {
                                            // A run above the minimum surface level stops
                                            // there too: below it the band takes its other
                                            // variant (`surface` is false).
                                            let lowest = match minimum {
                                                Some(level) if surface => {
                                                    band_low.max(write_min_y).max(level)
                                                }
                                                _ => band_low.max(write_min_y),
                                            };
                                            let mut run_low = y;
                                            if fill.vein_count == 0 {
                                                // No ore veins can interrupt: the run ends only
                                                // at a non-solid block or the band/bounds limit.
                                                // The range is inside the column cache.
                                                debug_assert!(
                                                    y <= column.high && lowest >= column.low
                                                );
                                                let mut idx = (y - column.low) as usize;
                                                let lowest_idx = (lowest - column.low) as usize;
                                                while idx > lowest_idx {
                                                    let next_idx = idx - 1;
                                                    if column.cache.kinds[next_idx]
                                                        != BlockKind::Solid
                                                    {
                                                        break;
                                                    }
                                                    idx = next_idx;
                                                }
                                                run_low = column.low + idx as i32;
                                            } else {
                                                loop {
                                                    let next = run_low.wrapping_sub(1);
                                                    if next < lowest {
                                                        break;
                                                    }
                                                    if column.kind(next) != BlockKind::Solid
                                                        || !worker.veins_miss(
                                                            fill,
                                                            BlockPos::new(x, next, z),
                                                        )?
                                                    {
                                                        break;
                                                    }
                                                    run_low = next;
                                                }
                                            }
                                            column.fill_opaque(run_low, y, fill.block)?;
                                            above = above.wrapping_add(y.wrapping_sub(run_low));
                                            // The run's blocks are written: the
                                            // loop continues below it.
                                            y = run_low.wrapping_sub(1);
                                            continue;
                                        }
                                    }
                                    if let Some(state) = worker
                                        .try_apply(band_rule.rule(), BlockPos::new(x, y, z))?
                                    {
                                        column.set_block(y, state)?;
                                    }
                                }
                            }
                        }
                    }
                    y = y.wrapping_sub(1);
                }
                let mut refresh_top = column.wrote_top;
                if let Some(biome) = &biome
                    && matches!(
                        biome.as_ref(),
                        "minecraft:frozen_ocean" | "minecraft:deep_frozen_ocean"
                    )
                {
                    let minimum = worker.minimum_surface_level()?;
                    extensions.frozen_ocean_with_melt(
                        &mut column,
                        [x, z],
                        original_top,
                        minimum,
                        |position, sea| {
                            worker
                                .melts_frozen_ocean(biome, position, sea)
                                .map_err(SurfaceError::from)
                        },
                    )?;
                    refresh_top = true;
                }
                if refresh_top {
                    tops[cell_idx] = first_available(chunk, lx, lz)?;
                }
            }
        }
        Ok(())
    })();
    let _ = COLUMN_CACHE.try_with(|slot| {
        if let Ok(mut guard) = slot.try_borrow_mut() {
            *guard = cache;
        }
    });
    worker.finish_shared_surface(shared, variants, cached_slot);
    result
}

/// Inputs of [`build_terrain_fused`]: the generation context, the noise
/// volume the final density is sampled over, the rule worker's root random
/// and surface queries, and the pipeline's sampler context (shared with the
/// aquifer and restored before return).
pub struct FusedTerrainInputs<'a, R: RandomSource, S: MaterialSurfaceQueries> {
    pub generation: WorldGenerationContext,
    pub noise_volume: DensityVolume,
    pub root: R::Positional,
    pub surface: S,
    pub preliminary_surface: Arc<dyn DensitySampler>,
    pub density_context: &'a mut SamplerContext,
    /// Rows of the noise volume, from the bottom, that can hold anything but air
    /// ([`SamplerContext::rows_below_sky`]).
    pub rows: usize,
}

/// The 26.4 `DimensionType.WAY_BELOW_MIN_Y` sentinel a solid run reaching
/// the column bottom reports as its ceiling index.
const WAY_BELOW_MIN_Y: i32 = -32512;

thread_local! {
    static DENSITY_CACHE: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
}

/// The block column the frozen-ocean extension writes through after a fused
/// column (`ChunkTerrainBuilder$1`): reads see the chunk, writes stop at the
/// generation bounds and at carved cells, and fluid writes are marked for
/// post-processing.
struct FrozenColumn<'a, 'r, B: TerrainBlockStates, F: FnMut([i32; 3]) -> bool> {
    chunk: &'a mut TerrainChunk<'r, B>,
    /// The walk's blocks, over the chunk's.
    marks: &'a mut Marks,
    x: i32,
    z: i32,
    lx: i32,
    lz: i32,
    gen_min_y: i32,
    gen_max_y: i32,
    carved_runs: &'a [(i32, i32)],
    filter: &'a mut F,
}
impl<B: TerrainBlockStates, F: FnMut([i32; 3]) -> bool> MaterialColumn
    for FrozenColumn<'_, '_, B, F>
{
    type Error = SurfaceError;
    fn block(&mut self, y: i32) -> Result<BlockStateId, SurfaceError> {
        let marked = self.marks.get([self.x, y, self.z]);
        Ok(marked.unwrap_or_else(|| self.chunk.block(self.x, y, self.z)))
    }
    fn set_block(&mut self, y: i32, state: BlockStateId) -> Result<(), SurfaceError> {
        if y < self.gen_min_y || y > self.gen_max_y {
            return Ok(());
        }
        let carved = self.carved_runs.iter().any(|&(lo, hi)| y >= lo && y <= hi)
            && (self.filter)([self.lx, y, self.lz]);
        if carved {
            return Ok(());
        }
        self.marks.replace([self.x, y, self.z], state);
        if self.chunk.block_properties(state).has_fluid() {
            self.chunk.mark_postprocessing(self.x, y, self.z);
        }
        Ok(())
    }
    fn is_air(&self, state: BlockStateId) -> bool {
        self.chunk.block_properties(state).is_air()
    }
    fn same_block(&self, left: BlockStateId, right: BlockStateId) -> bool {
        self.chunk.same_block(left, right)
    }
    fn top_block_y(&mut self, min_y: i32, max_y: i32) -> Result<i32, SurfaceError> {
        for y in (min_y..=max_y).rev() {
            let state = self.block(y)?;
            if !self.is_air(state) {
                return Ok(y);
            }
        }
        Ok(min_y.wrapping_sub(1))
    }
}

/// How many values `values` begins with that are rock, compared 16 at a time.
fn leading_rock(values: &[f32]) -> usize {
    let (chunks, _) = values.as_chunks::<16>();
    let whole = (chunks.iter())
        .take_while(|chunk| chunk.iter().fold(true, |all, &value| all & (value > 0.0)))
        .count()
        * 16;
    whole
        + values[whole..]
            .iter()
            .take_while(|&&value| value > 0.0)
            .count()
}
/// How many solid cells `cells` ends with, compared 16 at a time.
fn trailing_solid(cells: &[NoiseCellView]) -> usize {
    let solid = |cell: &NoiseCellView| matches!(cell, NoiseCellView::Solid);
    let (_, chunks) = cells.as_rchunks::<16>();
    let whole = (chunks.iter().rev())
        .take_while(|chunk| chunk.iter().fold(true, |all, cell| all & solid(cell)))
        .count()
        * 16;
    whole
        + cells[..cells.len() - whole]
            .iter()
            .rev()
            .take_while(|cell| solid(cell))
            .count()
}
/// Vanilla 26.4 `NoiseBasedChunkGenerator.buildTerrain` with
/// `ChunkTerrainBuilder.fillChunk`: final density is sampled in bulk, each
/// column's top is found, and then columns are prepared (aquifer substances
/// bottom-up), extended and walked top-down in X-major order, applying the
/// material rule, carving and the surface extensions per column. Writes go
/// to the sections directly; no worldgen heightmap is updated. Specialise
/// by Y band and batch provably constant spans of uncarved solid cells.
pub fn build_terrain_fused<R: RandomSource, S: MaterialSurfaceQueries, B: TerrainBlockStates>(
    chunk: &mut TerrainChunk<'_, B>,
    rule: &MaterialRule,
    shared: &mut Option<CompiledSurfaceRule<R>>,
    inputs: FusedTerrainInputs<'_, R, S>,
    extensions: &MaterialExtensions<R::Positional>,
    water_block: BlockStateId,
    final_density: &dyn DensitySampler,
    aquifer: &mut (impl TerrainAquifer + ?Sized),
    mask: &CarvingMask,
    blocks: &CarvingBlocks,
    mut filter: impl FnMut([i32; 3]) -> bool,
) -> Result<(), SurfaceError>
where
    R::Positional: Clone,
{
    let FusedTerrainInputs {
        generation,
        noise_volume: volume,
        root,
        surface,
        preliminary_surface,
        density_context,
        rows,
    } = inputs;
    let [sx, sy, sz] = volume.sizes();
    let [bx0, by0, bz0] = volume.minimum();
    let pos = chunk.position();
    if sx != 16
        || sz != 16
        || volume.steps() != [1; 3]
        || bx0 != pos.x.wrapping_shl(4)
        || bz0 != pos.z.wrapping_shl(4)
        || by0 < chunk.min_y()
        || i64::from(by0) + sy as i64 > i64::from(chunk.min_y()) + i64::from(chunk.height())
    {
        return Err(TerrainError::InvalidVolume.into());
    }
    let mut density = DENSITY_CACHE
        .try_with(|slot| {
            slot.try_borrow_mut()
                .map(|mut guard| std::mem::take(&mut *guard))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = (|| -> Result<(), SurfaceError> {
        // Above `rows` the density is negative and the aquifer gives air.
        let rows = rows.min(sy);
        let sampled = DensityVolume::new([16, rows.max(1) as i32, 16], [bx0, by0, bz0], [1; 3])
            .map_err(|_| SurfaceError::InvalidVolume)?;
        let sy = sampled.sizes()[1];
        let size = sampled.size();
        if density.len() < size {
            density.resize(size, 0.0);
        }
        density[..size].fill(0.0);
        let air = chunk.air_state();
        let air_above = aquifer.air_above_y();
        let limit = if aquifer.sign_only() {
            i32::MIN
        } else {
            air_above.unwrap_or(i32::MAX)
        };
        density_context
            .sample_terrain(final_density, &mut density[..size], sampled, limit)
            .map_err(|e| SurfaceError::from(TerrainError::from(e)))?;
        // 26.4 `DensityVolume` is X-outermost: `y + (z + x * sizeZ) * sizeY`.
        let index = |x: usize, y: usize, z: usize| (z + x * sz) * sy + y;
        // NoiseChunk's constructor: every column's top index, Z-major,
        // scanning down to the first cell whose substance is not air.
        let mut column_tops = [-1i32; 256];
        // Above `air_above`, every `!(value > 0.0)` cell (including `<= 0.0` and `NaN`) is air
        // and skips the aquifer. Scan all 256 columns' `[air_start..sy]` ranges in one SIMD batch
        // (dispatched once per chunk with `Wisdom`, sequential in X-outermost memory order).
        let air_start = match air_above {
            Some(limit) => (i64::from(limit) - i64::from(by0) + 1).clamp(0, sy as i64) as usize,
            None => sy,
        };
        let mut top_above = [-1i32; 256];
        if air_start < sy {
            super::density_scan::find_columns_last_gt_zero(
                &density[..size],
                sy,
                air_start,
                &mut top_above,
            );
        }
        // Rows of a column the aquifer already gave as air wherever there is no rock.
        const NO_ROWS: [i32; 2] = [i32::MAX, i32::MIN];
        let air_rows = |aquifer: &_, at| match air_above {
            Some(_) => TerrainAquifer::air_rows(aquifer, at).unwrap_or(NO_ROWS),
            None => NO_ROWS,
        };
        for z in 0..sz {
            for x in 0..sx {
                let col_idx = x + z * 16;
                let found = top_above[col_idx];
                let mut top = -1i32;
                if found >= 0 {
                    aquifer.note_skipped();
                    top = found;
                } else {
                    if air_start < sy {
                        aquifer.note_skipped();
                    }
                    let mut open = NO_ROWS;
                    for i in (0..air_start).rev() {
                        let y = by0.wrapping_add(i as i32);
                        let value = density[index(x, i, z)];
                        if value > 0.0 {
                            aquifer.note_skipped();
                            top = i as i32;
                            break;
                        }
                        if y >= open[0] {
                            continue;
                        }
                        let at = [bx0.wrapping_add(x as i32), y, bz0.wrapping_add(z as i32)];
                        let substance =
                            aquifer.compute_substance(density_context, at, f64::from(value))?;
                        if substance != Some(air) {
                            top = i as i32;
                            break;
                        }
                        open = air_rows(aquifer, at);
                    }
                }
                column_tops[col_idx] = top;
            }
        }
        let sy = volume.sizes()[1];
        // Material-rule worker over the noise volume up to the highest y an
        // ore vein can place a block at, sharing the pipeline sampler context
        // as `build_surface_shared` does.
        let vein_top = (shared.as_ref())
            .map_or_else(|| rule.ore_vein_top(), |compiled| compiled.ore_vein_top)
            .clamp(by0, by0 + sy as i32 - 1);
        let vein_volume = DensityVolume::new([16, vein_top - by0 + 1, 16], [bx0, by0, bz0], [1; 3])
            .map_err(|_| SurfaceError::InvalidVolume)?;
        let mut sources = MaterialDensitySources::new(
            surface,
            vein_volume,
            preliminary_surface,
            SamplerContext::default(),
        )?;
        std::mem::swap(sources.sampler_context_mut(), density_context);
        let mut worker = MaterialConditions::<R, _>::new(generation, root, sources);
        let (mut variants, cached_slot) = worker.prepare_shared_surface(rule, shared)?;
        let gen_min_y = chunk.min_y();
        let gen_max_y = gen_min_y.wrapping_add(chunk.height()).wrapping_sub(1);
        // Carved runs per local column, for the walk and the frozen column.
        let mut runs: Vec<Vec<(i32, i32)>> = vec![Vec::new(); 256];
        if !mask.is_empty() {
            for column in mask.columns() {
                if (0..16).contains(&column.x) && (0..16).contains(&column.z) {
                    runs[(column.x as usize) * 16 + column.z as usize]
                        .push((column.min_y, column.max_y));
                }
            }
        }
        let check_extensions = extensions_possible(&worker);
        let mut cells = vec![NoiseCellView::Air; sy];
        // Read only for fluid cells, and written with each of them.
        let mut fluid_updates = vec![false; sy];
        // `cells` from here up are air.
        let mut air_from = 0usize;
        let mut marks = Marks::new(gen_min_y, chunk.height());
        let entries = chunk.postprocessing_lens();
        let walked = (|| -> Result<(), SurfaceError> {
            for xi in 0..sx {
                let bx = bx0.wrapping_add(xi as i32);
                for zi in 0..sz {
                    let bz = bz0.wrapping_add(zi as i32);
                    let col_top = column_tops[xi + zi * 16];
                    // NoiseChunk.prepareColumn: aquifer substances bottom-up
                    // to the column top, capturing each fluid cell's
                    // pending-update flag.
                    let filled = (col_top + 1) as usize;
                    let bottom = index(xi, 0, zi);
                    let values = &density[bottom..bottom + filled];
                    let mut open = NO_ROWS;
                    let mut i = 0usize;
                    while i < filled {
                        // A run of rock is most of a column: one step for all of it.
                        let rock = leading_rock(&values[i..]);
                        if rock > 0 {
                            cells[i..i + rock].fill(NoiseCellView::Solid);
                            aquifer.note_skipped();
                            i += rock;
                            continue;
                        }
                        let y = by0.wrapping_add(i as i32);
                        cells[i] = if air_above.is_some_and(|limit| y > limit) || y <= open[1] {
                            aquifer.note_skipped();
                            NoiseCellView::Air
                        } else {
                            match aquifer.compute_substance(
                                worker.sampler_context_mut(),
                                [bx, y, bz],
                                f64::from(values[i]),
                            )? {
                                None => NoiseCellView::Solid,
                                Some(state) if state == air => {
                                    open = air_rows(aquifer, [bx, y, bz]);
                                    NoiseCellView::Air
                                }
                                Some(state) => {
                                    fluid_updates[i] = aquifer.should_schedule_fluid_update();
                                    NoiseCellView::Fluid(state)
                                }
                            }
                        };
                        i += 1;
                    }
                    if filled < air_from {
                        cells[filled..air_from].fill(NoiseCellView::Air);
                    }
                    let top_plus_one = by0.wrapping_add(col_top).wrapping_add(1);
                    // Only the extension hooks read the column's biome.
                    let biome = if check_extensions {
                        Some(
                            worker
                                .biome_at(BlockPos::new(bx, top_plus_one, bz))?
                                .ok_or(MaterialRuleError::MissingBiome)?,
                        )
                    } else {
                        None
                    };
                    let mut top_index = col_top;
                    if biome.as_deref() == Some("minecraft:eroded_badlands") {
                        top_index = {
                            let is_water =
                                |state: BlockStateId| chunk.same_block(state, water_block);
                            extensions.eroded_badlands_column(
                                &mut cells, by0, top_index, bx, bz, &is_water,
                            )
                        };
                    }
                    // The badlands hook returns the highest cell it filled.
                    air_from = (top_index + 1) as usize;
                    let column_runs = &runs[(xi as i32 * 16 + zi as i32) as usize];
                    let carved_at = |y: i32, filter: &mut dyn FnMut([i32; 3]) -> bool| {
                        column_runs.iter().any(|&(lo, hi)| y >= lo && y <= hi)
                            && filter([xi as i32, y, zi as i32])
                    };
                    // ChunkTerrainBuilder.fillColumn's descending walk.
                    let gradient_x = column_tops[((xi + 1).min(15)) + zi * 16]
                        .wrapping_sub(column_tops[(xi.saturating_sub(1)) + zi * 16]);
                    let gradient_z = column_tops[xi + ((zi + 1).min(15)) * 16]
                        .wrapping_sub(column_tops[xi + (zi.saturating_sub(1)) * 16]);
                    worker.update_xz(bx, bz, gradient_x, gradient_z);
                    let mut above = 0i32;
                    let mut water = i32::MIN;
                    let mut ceiling = i32::MAX;
                    // Re-resolve after crossing a band boundary, including
                    // when air or fluid has skipped several bands at once.
                    let mut band: Option<(i32, Option<BandRule>)> = None;
                    // Whether this solid run is below every floor depth range,
                    // and so has its band's shorter rule.
                    let mut below_floors = false;
                    let mut found_surface = false;
                    let mut next = top_index;
                    while next >= 0 {
                        let i = next;
                        next -= 1;
                        let iu = i as usize;
                        let y = by0.wrapping_add(i);
                        let in_bounds = y >= gen_min_y && y <= gen_max_y;
                        match cells[iu] {
                            NoiseCellView::Air => {
                                above = 0;
                                water = i32::MIN;
                                found_surface &= carved_at(y, &mut filter);
                            }
                            NoiseCellView::Fluid(state) => {
                                if water == i32::MIN {
                                    water = y.wrapping_add(1);
                                }
                                // Where nothing is carved, the rest of a run of one
                                // fluid only needs its blocks and update marks.
                                if column_runs.is_empty() && !chunk.block_properties(state).is_air()
                                {
                                    let low = cells[..iu]
                                        .iter()
                                        .rposition(|&cell| cell != NoiseCellView::Fluid(state))
                                        .map_or(0, |below| below + 1);
                                    let len = (iu - low + 1) as i32;
                                    marks.run([bx, y, bz], len, Marked::Block(state));
                                    for marked in (low..=iu).rev() {
                                        if fluid_updates[marked] {
                                            let y = by0.wrapping_add(marked as i32);
                                            chunk.mark_postprocessing(bx, y, bz);
                                        }
                                    }
                                    next = low as i32 - 1;
                                    continue;
                                }
                                if in_bounds {
                                    marks.run([bx, y, bz], 1, Marked::Block(state));
                                    if fluid_updates[iu] {
                                        chunk.mark_postprocessing(bx, y, bz);
                                    }
                                }
                                found_surface &= carved_at(y, &mut filter);
                            }
                            NoiseCellView::Solid => {
                                if i <= ceiling {
                                    let rock = trailing_solid(&cells[..iu]);
                                    ceiling = if rock == iu {
                                        WAY_BELOW_MIN_Y
                                    } else {
                                        (iu - rock) as i32
                                    };
                                }
                                above = above.wrapping_add(1);
                                if !in_bounds {
                                    continue;
                                }
                                let depth = i.wrapping_sub(ceiling).wrapping_add(1);
                                // A block under a carved surface may have the rule
                                // applied again as the run's first: keep its floors.
                                let below = !found_surface
                                    && above > 1
                                    && (below_floors || worker.below_floors(&variants, above));
                                if below != below_floors {
                                    below_floors = below;
                                    band = None;
                                }
                                let (band_low, band_rule) = match band {
                                    Some(active) if y >= active.0 => active,
                                    _ => *band.insert(worker.descending_band(
                                        &mut variants,
                                        y,
                                        below_floors,
                                    )),
                                };
                                // A fill is a fixed block preceded only by possible
                                // ore veins. Stay inside this solid span and stop
                                // before any mask entry, even if the filter might
                                // reject it: calling the filter can have effects.
                                if !found_surface
                                    && let Some(
                                        rule @ (BandRule::Fill(_, id) | BandRule::Edge(_, id)),
                                    ) = band_rule
                                {
                                    let fill = variants.fill(id);
                                    let mut low = band_low.max(by0.wrapping_add(ceiling.max(0)));
                                    for &(lo, hi) in column_runs {
                                        if lo <= y && hi >= low {
                                            low = hi.saturating_add(1);
                                        }
                                    }
                                    if low < y {
                                        let len = worker.prefilled_misses(
                                            fill,
                                            BlockPos::new(bx, y, bz),
                                            (y - low + 1) as usize,
                                        );
                                        if len > 1 {
                                            blocks.is_uncarvable(fill.block)?;
                                            let props = chunk.block_properties(fill.block);
                                            let mut whole = !props.is_air() && !props.has_fluid();
                                            // Bedrock and deepslate begin over a few rows.
                                            let block = match rule {
                                                BandRule::Edge(rule, _) => {
                                                    for state in worker.edge_states(rule) {
                                                        blocks.is_uncarvable(state)?;
                                                        let props = chunk.block_properties(state);
                                                        whole &=
                                                            !props.is_air() && !props.has_fluid();
                                                    }
                                                    Marked::Edge(rule, fill.block)
                                                }
                                                _ => Marked::Block(fill.block),
                                            };
                                            if whole {
                                                marks.run([bx, y, bz], len as i32, block);
                                                let more = len as i32 - 1;
                                                above = above.wrapping_add(more);
                                                next -= more;
                                                continue;
                                            }
                                        }
                                    }
                                }
                                let mut rule_result = match band_rule {
                                    None => None,
                                    Some(BandRule::Fill(_, id))
                                        if variants.fill(id).vein_count == 0 =>
                                    {
                                        Some(variants.fill(id).block)
                                    }
                                    Some(rule) => {
                                        worker.update_y(above, depth, water, y);
                                        worker.try_apply(rule.rule(), BlockPos::new(bx, y, bz))?
                                    }
                                };
                                let carved = carved_at(y, &mut filter);
                                let uncarvable = match rule_result {
                                    Some(state) => blocks.is_uncarvable(state)?,
                                    None => false,
                                };
                                if carved && !uncarvable {
                                    let known = y >= open[0] && y <= open[1];
                                    let substance = if known {
                                        Some(air)
                                    } else {
                                        aquifer.compute_substance(
                                            worker.sampler_context_mut(),
                                            [bx, y, bz],
                                            0.0,
                                        )?
                                    };
                                    if !known && substance == Some(air) {
                                        open = air_rows(aquifer, [bx, y, bz]);
                                    }
                                    match substance {
                                        Some(state) if state == air => {
                                            found_surface |= above == 1;
                                            continue;
                                        }
                                        Some(state) => {
                                            found_surface |= above == 1;
                                            marks.run([bx, y, bz], 1, Marked::Block(state));
                                            if aquifer.should_schedule_fluid_update() {
                                                chunk.mark_postprocessing(bx, y, bz);
                                            }
                                            continue;
                                        }
                                        None => {}
                                    }
                                }
                                if found_surface {
                                    if let (Some(state), Some(rule)) = (rule_result, band_rule)
                                        && blocks.is_dirt(state)?
                                    {
                                        // Vanilla `fillColumn` re-applies the rule
                                        // with this cell's depth, not 1.
                                        worker.update_y(1, depth, water, y);
                                        rule_result = worker
                                            .try_apply(rule.rule(), BlockPos::new(bx, y, bz))?;
                                    }
                                    found_surface = false;
                                }
                                if let Some(state) = rule_result {
                                    marks.run([bx, y, bz], 1, Marked::Block(state));
                                    if chunk.block_properties(state).has_fluid() {
                                        chunk.mark_postprocessing(bx, y, bz);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(biome) = biome.as_deref()
                        && matches!(
                            biome,
                            "minecraft:frozen_ocean" | "minecraft:deep_frozen_ocean"
                        )
                    {
                        let minimum = worker.minimum_surface_level()?;
                        let mut column = FrozenColumn {
                            chunk,
                            marks: &mut marks,
                            x: bx,
                            z: bz,
                            lx: xi as i32,
                            lz: zi as i32,
                            gen_min_y,
                            gen_max_y,
                            carved_runs: column_runs,
                            filter: &mut filter,
                        };
                        extensions.frozen_ocean_with_melt(
                            &mut column,
                            [bx, bz],
                            top_plus_one,
                            minimum,
                            |position, sea| {
                                worker
                                    .melts_frozen_ocean(biome, position, sea)
                                    .map_err(SurfaceError::from)
                            },
                        )?;
                    }
                }
            }
            Ok(())
        })();
        let result = walked.and_then(|()| marks.check(&worker, chunk));
        let result = match result {
            Ok(()) => marks.write(&worker, chunk),
            Err(error) => {
                // No block is written, so no fluid needs an update.
                chunk.truncate_postprocessing(&entries);
                Err(error)
            }
        };
        worker.finish_shared_surface(shared, variants, cached_slot);
        let (_, mut context) = worker.into_surface().into_parts();
        std::mem::swap(&mut context, density_context);
        result
    })();
    let _ = DENSITY_CACHE.try_with(|slot| {
        if let Ok(mut guard) = slot.try_borrow_mut() {
            *guard = density;
        }
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DATA_VERSION,
        chunk::PalettedContainer,
        heightmap::{HeightmapState, HeightmapType},
        registry::{BlockRegistry, BlockStateId},
        worldgen::terrain::{PreLightChunkStage, TerrainBlockStates},
    };
    use horizon_core::random::LegacyRandom;
    use horizon_core::{nbt::Tag, position::ChunkPos};

    mod fused;

    const STONE: BlockStateId = BlockStateId(2);

    #[derive(Clone, Copy)]
    struct State(u32);
    impl HeightmapState for State {
        fn is_air(self) -> bool {
            self.0 < 2
        }
        fn is_air_block(self) -> bool {
            self.0 == 0
        }
        fn has_fluid(self) -> bool {
            self.0 == 3
        }
        fn blocks_motion_in_heightmap(self) -> bool {
            self.0 == 2
        }
        fn blocks_motion_in_heightmap_no_leaves(self) -> bool {
            self.0 == 2
        }
    }
    struct Properties;
    impl TerrainBlockStates for Properties {
        type State = State;
        fn heightmap_state(&self, id: BlockStateId) -> State {
            State(id.0)
        }
    }
    fn registry() -> BlockRegistry {
        let names = [
            "minecraft:air",
            "minecraft:void_air",
            "minecraft:stone",
            "minecraft:water",
            "minecraft:dirt",
            "minecraft:grass_block",
            "minecraft:mycelium",
            "minecraft:iron_ore",
        ];
        let states = names.map(|name| Tag::compound([("id", Tag::String(name.into()))]));
        let defaults = names
            .iter()
            .enumerate()
            .map(|(id, name)| ((*name).into(), Tag::Int(id as i32)))
            .collect();
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("states", Tag::List(states.to_vec())),
            ("defaults", Tag::Compound(defaults)),
        ]))
        .unwrap()
    }
    /// A chunk whose columns are stone up to `top` and air above it, written
    /// without a stage, so neither heightmap exists yet.
    fn chunk(registry: &BlockRegistry, top: i32) -> TerrainChunk<'_, Properties> {
        let mut chunk =
            TerrainChunk::new(ChunkPos::new(0, 0), -64, 128, registry, Properties).unwrap();
        chunk.set_generation_stage(PreLightChunkStage::Biomes);
        for y in -64..=top {
            for x in 0..16 {
                for z in 0..16 {
                    chunk.set_block_raw(x, y, z, STONE).unwrap();
                }
            }
        }
        chunk
    }
    /// The path `fill_opaque` replaces: one `set_block` per y, top down.
    fn write_per_block(
        chunk: &mut TerrainChunk<'_, Properties>,
        x: i32,
        z: i32,
        low: i32,
        high: i32,
        state: BlockStateId,
    ) {
        let mut bounds = chunk.worldgen_column_bounds(x, z);
        for y in (low..=high).rev() {
            if chunk.block(x, y, z) != state {
                chunk
                    .set_block_worldgen_column(x, y, z, state, &mut bounds)
                    .unwrap();
            }
        }
    }
    fn assert_same(a: &TerrainChunk<'_, Properties>, b: &TerrainChunk<'_, Properties>) {
        // Packed as saves are, which drops the order the blocks joined the palette in.
        let saved = |chunk: &TerrainChunk<'_, Properties>, section| {
            let tag = chunk.section(section).unwrap().to_nbt().unwrap();
            PalettedContainer::from_nbt(&tag, 4096, 4).unwrap().to_nbt()
        };
        for section in 0..a.height() as usize / 16 {
            assert_eq!(saved(a, section), saved(b, section), "section {section}");
        }
        for kind in HeightmapType::ALL {
            assert_eq!(
                a.heightmap(kind).map(|map| map.raw_data()),
                b.heightmap(kind).map(|map| map.raw_data()),
                "{kind:?}"
            );
        }
        assert_eq!(a.postprocessing(), b.postprocessing());
        for y in a.min_y()..a.min_y() + a.height() {
            for x in 0..16 {
                for z in 0..16 {
                    assert_eq!(a.block(x, y, z), b.block(x, y, z), "{x} {y} {z}");
                }
            }
        }
    }

    /// A run fill leaves the chunk and its heightmaps exactly as one write per
    /// block does, with the maps missing (so the first write primes them) and
    /// present, over runs that start in air, in stone or on the chunk's floor.
    #[test]
    fn fill_opaque_writes_what_a_write_per_block_writes() {
        let registry = registry();
        for primed in [false, true] {
            for (top, low, high) in [
                (0, -40, 12),
                (0, -64, 63),
                (0, -16, -1),
                (0, 0, 0),
                (0, 5, 12),
                (40, -60, 40),
            ] {
                let (mut per_block, mut filled) = (chunk(&registry, top), chunk(&registry, top));
                if primed {
                    for chunk in [&mut per_block, &mut filled] {
                        chunk.prime_heightmaps(&HeightmapType::ALL).unwrap();
                    }
                }
                write_per_block(&mut per_block, 3, 5, low, high, STONE);
                let mut cache = ColumnCache::default();
                Column::new(&mut filled, 3, 5, -64, 63, 63, &mut cache)
                    .fill_opaque(low, high, STONE)
                    .unwrap();
                assert_same(&per_block, &filled);
            }
        }
        // A write that changes nothing either way, and one the write bounds
        // clip, leave the same chunk.
        let (mut per_block, mut filled) = (chunk(&registry, 0), chunk(&registry, 0));
        write_per_block(&mut per_block, 0, 0, -70, -64, STONE);
        let mut cache = ColumnCache::default();
        Column::new(&mut filled, 0, 0, -64, 0, 0, &mut cache)
            .fill_opaque(-70, -64, STONE)
            .unwrap();
        assert_same(&per_block, &filled);
        // Below the chunk: the run stops at the write bounds.
        assert_ne!(filled.block(0, -70, 0), STONE);
    }

    #[derive(Debug)]
    struct ConstNoise(f32);
    impl horizon_core::noise::Noise for ConstNoise {
        fn range(&self) -> Result<[f32; 2], horizon_core::noise::NanRange> {
            Ok([self.0, self.0])
        }
        fn get2(&self, _: f64, _: f64) -> f32 {
            self.0
        }
        fn get3(&self, _: f64, _: f64, _: f64) -> f32 {
            self.0
        }
    }

    #[derive(Debug)]
    struct ZeroDensity;
    impl DensitySampler for ZeroDensity {
        fn sample_value(
            &self,
            _: &mut SamplerContext,
            _: [i32; 3],
        ) -> Result<f32, horizon_core::density::SampleError> {
            Ok(0.0)
        }
    }

    struct ExtensionSurface {
        biome: &'static str,
        possible_ids: Option<Vec<u64>>,
        numbered: bool,
    }
    impl MaterialSurfaceQueries for ExtensionSurface {
        fn possible_biome_ids(&self) -> Option<&[u64]> {
            self.possible_ids.as_deref()
        }
        fn biome_index(&self, name: &str) -> Option<Option<u32>> {
            if !self.numbered {
                return None;
            }
            Some(match name {
                "minecraft:plains" => Some(0),
                "minecraft:eroded_badlands" => Some(1),
                "minecraft:frozen_ocean" => Some(2),
                _ => None,
            })
        }
        fn biome(&mut self, _: BlockPos) -> Result<Option<Arc<str>>, MaterialRuleError> {
            Ok(Some(Arc::from(self.biome)))
        }
        fn biome_id(&mut self, _: BlockPos) -> Result<Option<u32>, MaterialRuleError> {
            Ok(match self.biome {
                "minecraft:plains" => Some(0),
                "minecraft:eroded_badlands" => Some(1),
                "minecraft:frozen_ocean" => Some(2),
                _ => None,
            })
        }
        fn surface_depth(&mut self, _: i32, _: i32) -> i32 {
            0
        }
        fn surface_secondary(&mut self, _: i32, _: i32) -> f64 {
            0.0
        }
    }

    type SurfaceSeed = <horizon_core::random::LegacyRandom as RandomSource>::Positional;

    fn test_extensions(root: SurfaceSeed) -> MaterialExtensions<SurfaceSeed> {
        use crate::worldgen::material_extensions::{ExtensionBlocks, ExtensionNoises};
        let noise: Arc<dyn horizon_core::noise::Noise> = Arc::new(ConstNoise(0.5));
        MaterialExtensions::new(
            root,
            ExtensionBlocks {
                default: STONE,
                water: BlockStateId(3),
                packed_ice: STONE,
                snow: STONE,
            },
            ExtensionNoises {
                badlands_surface: Arc::clone(&noise),
                badlands_pillar: Arc::clone(&noise),
                badlands_roof: Arc::clone(&noise),
                iceberg_surface: Arc::clone(&noise),
                iceberg_pillar: Arc::clone(&noise),
                iceberg_roof: Arc::clone(&noise),
            },
            0,
        )
    }

    fn compare_surface_hint<'a, S: MaterialSurfaceQueries>(
        registry: &'a BlockRegistry,
        root: SurfaceSeed,
        extensions: &MaterialExtensions<SurfaceSeed>,
        hinted: S,
        full: S,
    ) -> TerrainChunk<'a, Properties> {
        use horizon_core::random::LegacyRandom;

        let generation = WorldGenerationContext::new(-64, 128, 0);
        let volume = DensityVolume::new([16, 128, 16], [0, -64, 0], [1, 1, 1]).unwrap();
        let prelim: Arc<dyn DensitySampler> = Arc::new(ZeroDensity);
        let rule = MaterialRule::Block(STONE);
        let mut with_hint = chunk(registry, 10);
        let mut full_scan = chunk(registry, 10);
        let mut ctx_a = SamplerContext::default();
        let mut ctx_b = SamplerContext::default();
        let inputs = |surface, density_context| SurfaceInputs {
            generation,
            noise_volume: volume,
            root,
            surface,
            preliminary_surface: Arc::clone(&prelim),
            density_context,
            write_min_y: -64,
            write_max_y: 63,
        };
        let mut shared = None;
        build_surface_shared::<LegacyRandom, _, _>(
            &mut with_hint,
            &rule,
            &mut shared,
            inputs(hinted, &mut ctx_a),
            extensions,
        )
        .unwrap();
        build_surface::<LegacyRandom, _, _>(
            &mut full_scan,
            rule,
            inputs(full, &mut ctx_b),
            extensions,
        )
        .unwrap();
        assert_same(&with_hint, &full_scan);
        with_hint
    }

    #[test]
    fn check_extensions_matches_full_scan_and_handles_unnumbered_surface() {
        let registry = registry();
        let root = LegacyRandom::new(99).fork_positional();
        let extensions = test_extensions(root);

        for (biome, possible_ids, numbered, expect_pillar) in [
            ("minecraft:plains", Some(vec![1 << 0]), true, false),
            ("minecraft:eroded_badlands", Some(vec![1 << 1]), true, true),
            ("minecraft:eroded_badlands", Some(vec![]), false, true),
        ] {
            let surface = |possible_ids| ExtensionSurface {
                biome,
                possible_ids,
                numbered,
            };
            let with_hint = compare_surface_hint(
                &registry,
                root,
                &extensions,
                surface(possible_ids),
                surface(None),
            );
            let raised = (11..64).any(|y| with_hint.block(0, y, 0) == STONE);
            assert_eq!(raised, expect_pillar, "biome={biome}, numbered={numbered}");
        }
    }

    struct RegionSurface<'a> {
        region: &'a crate::worldgen::biome_chunk::BiomeRegion<u32>,
        possible_ids: Option<Vec<u64>>,
    }
    impl MaterialSurfaceQueries for RegionSurface<'_> {
        fn possible_biome_ids(&self) -> Option<&[u64]> {
            self.possible_ids.as_deref()
        }
        fn biome_index(&self, name: &str) -> Option<Option<u32>> {
            Some(match name {
                "minecraft:plains" => Some(0),
                "minecraft:eroded_badlands" => Some(1),
                "minecraft:desert" => Some(2),
                _ => None,
            })
        }
        fn biome(&mut self, pos: BlockPos) -> Result<Option<Arc<str>>, MaterialRuleError> {
            let id = *self
                .region
                .biome(pos)
                .map_err(|_| MaterialRuleError::MissingBiome)?;
            let name = match id {
                0 => "minecraft:plains",
                1 => "minecraft:eroded_badlands",
                2 => "minecraft:desert",
                _ => return Ok(None),
            };
            Ok(Some(Arc::from(name)))
        }
        fn biome_id(&mut self, pos: BlockPos) -> Result<Option<u32>, MaterialRuleError> {
            Ok(Some(
                *self
                    .region
                    .biome(pos)
                    .map_err(|_| MaterialRuleError::MissingBiome)?,
            ))
        }
        fn surface_depth(&mut self, _: i32, _: i32) -> i32 {
            0
        }
        fn surface_secondary(&mut self, _: i32, _: i32) -> f64 {
            0.0
        }
    }

    #[test]
    fn badlands_border_chunk_with_region_bitset_matches_unconditional_path() {
        use crate::worldgen::biome_chunk::{BiomeChunk, BiomeRegion};
        use horizon_core::biome::obfuscate_seed;

        let registry = registry();
        let root = LegacyRandom::new(99).fork_positional();
        let extensions = test_extensions(root);

        // Center chunk (0, 0) is entirely plains; surrounding neighbor chunks
        // hold either eroded_badlands (id 1) or desert (id 2). Voronoi biome
        // zoom bleeds neighbor biomes across the border of chunk (0, 0), so
        // the 3x3 possible-biome bitset must cover every biome a column can see.
        for (neighbor_id, expect_border_pillars) in [(1u32, true), (2u32, false)] {
            let mut chunks = Vec::with_capacity(9);
            let mut mask = 0u64;
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let biome_id = if dx == 0 && dz == 0 { 0 } else { neighbor_id };
                    mask |= 1 << biome_id;
                    chunks
                        .push(BiomeChunk::new(ChunkPos::new(dx, dz), -64, 128, biome_id).unwrap());
                }
            }
            let region = BiomeRegion::new(chunks, obfuscate_seed(42)).unwrap();

            let surface = |possible_ids| RegionSurface {
                region: &region,
                possible_ids,
            };
            let with_hint = compare_surface_hint(
                &registry,
                root,
                &extensions,
                surface(Some(vec![mask])),
                surface(None),
            );

            let mut saw_pillar = false;
            let mut saw_plain = false;
            for lx in 0..16 {
                for lz in 0..16 {
                    if (11..64).any(|y| with_hint.block(lx, y, lz) == STONE) {
                        saw_pillar = true;
                    } else {
                        saw_plain = true;
                    }
                }
            }
            assert_eq!(
                saw_pillar, expect_border_pillars,
                "neighbor_id={neighbor_id}"
            );
            assert!(
                saw_plain,
                "expected interior plains columns without pillars (neighbor_id={neighbor_id})"
            );
        }
    }

    /// A shelf with a cave, a fluid pocket, and two ore layers. A carved
    /// block cuts a solid span but its filtered neighbour stays in place.
    #[test]
    fn fused_column_respects_surface_veins_gaps_and_carvings() {
        use crate::worldgen::{aquifer::AquiferError, material_condition::MaterialCondition};
        use horizon_core::density::SampleError;

        #[derive(Debug)]
        struct Field(fn(i32) -> f32);
        impl DensitySampler for Field {
            fn sample_value(
                &self,
                _: &mut SamplerContext,
                p: [i32; 3],
            ) -> Result<f32, SampleError> {
                Ok((self.0)(p[1]))
            }
        }
        #[derive(Clone, Copy, PartialEq)]
        enum Fault {
            None,
            /// An error at the last column's pocket.
            Error,
            /// A block the registry doesn't have, where a carver was.
            Unknown,
        }
        struct Pockets(Fault);
        impl TerrainAquifer for Pockets {
            fn air_above_y(&self) -> Option<i32> {
                Some(0)
            }
            fn compute_substance(
                &mut self,
                _: &mut SamplerContext,
                p: [i32; 3],
                _: f64,
            ) -> Result<Option<BlockStateId>, AquiferError> {
                if self.0 == Fault::Error && p == [15, -42, 15] {
                    return Err(SampleError::ZeroGradientPeriod.into());
                }
                if self.0 == Fault::Unknown && p == [2, -26, 3] {
                    return Ok(Some(BlockStateId(9999)));
                }
                Ok(Some(if p[1] < -35 { WATER } else { AIR }))
            }
            fn should_schedule_fluid_update(&self) -> bool {
                true
            }
        }

        const AIR: BlockStateId = BlockStateId(0);
        const WATER: BlockStateId = BlockStateId(3);
        const DIRT: BlockStateId = BlockStateId(4);
        const ORE: BlockStateId = BlockStateId(7);
        let registry = registry();
        let blocks = CarvingBlocks::from_registry(&registry, &Default::default()).unwrap();
        let mut mask = CarvingMask::new(-64, 63).unwrap();
        for y in [-26, -25] {
            mask.carve(2, y, 3).unwrap();
        }
        let root = LegacyRandom::new(99).fork_positional();
        let rule = MaterialRule::Sequence(vec![
            MaterialRule::Condition {
                if_true: MaterialCondition::AbovePreliminarySurface,
                then_run: Box::new(MaterialRule::Block(DIRT)),
            },
            MaterialRule::OreVein {
                ore: ORE,
                raw_ore: ORE,
                filler: ORE,
                raw_ore_chance: 0.,
                density: Arc::new(Field(|y| match y {
                    -11 => 1.,
                    -32 => f32::NAN,
                    _ => -1.,
                })),
                richness: Arc::new(ZeroDensity),
                filler_gap: Arc::new(ZeroDensity),
                positive_y: [-55, 0],
                two_d: [false; 3],
            },
            MaterialRule::Block(STONE),
        ]);
        let mut shared = None;
        for (level, fault) in [
            (0, Fault::None),
            (4, Fault::None),
            (4, Fault::Error),
            (4, Fault::Unknown),
        ] {
            let mut actual = chunk(&registry, -65);
            let mut expected = chunk(&registry, -65);
            let result = build_terrain_fused::<LegacyRandom, _, _>(
                &mut actual,
                &rule,
                &mut shared,
                FusedTerrainInputs {
                    generation: WorldGenerationContext::new(-64, 128, 0),
                    noise_volume: DensityVolume::new([16, 128, 16], [0, -64, 0], [1; 3]).unwrap(),
                    root,
                    surface: ExtensionSurface {
                        biome: "minecraft:plains",
                        possible_ids: Some(vec![1]),
                        numbered: true,
                    },
                    preliminary_surface: Arc::new(Field(if level == 0 { |_| 0. } else { |_| 4. })),
                    density_context: &mut SamplerContext::default(),
                    rows: 128,
                },
                &test_extensions(root),
                WATER,
                &Field(|y| {
                    if y > 22 || matches!(y, -19 | -42) {
                        -1.
                    } else {
                        1.
                    }
                }),
                &mut Pockets(fault),
                &mask,
                &blocks,
                |p| p[1] != -25,
            );
            assert_eq!(result.is_err(), fault != Fault::None);
            if result.is_err() {
                // Neither blocks nor the updates of blocks that were never written.
                assert_same(&actual, &expected);
                continue;
            }
            for x in 0..16 {
                for z in 0..16 {
                    for y in (-64..=22).rev() {
                        let block = match y {
                            -42 => WATER,
                            -19 => continue,
                            -26 if x == 2 && z == 3 => continue,
                            -32 | -11 => ORE,
                            _ if y >= level - 8 => DIRT,
                            _ => STONE,
                        };
                        expected.set_block_raw(x, y, z, block).unwrap();
                        if block == WATER {
                            expected.mark_postprocessing(x, y, z);
                        }
                    }
                }
            }
            assert_same(&actual, &expected);
        }
    }
}
