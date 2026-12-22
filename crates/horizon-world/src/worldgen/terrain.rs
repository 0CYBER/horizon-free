//! Noise-stage chunk filling. Material rules, structures and chunk lifecycle are
//! separate stages; this module does not produce a complete generated chunk.
use super::aquifer::{
    AquiferBlockStates, AquiferError, DisabledAquifer, FluidPicker, NoiseBasedAquifer,
};
use crate::{
    chunk::BlockSection,
    heightmap::{
        Heightmap, HeightmapChunk, HeightmapError, HeightmapState, HeightmapType, SectionIds,
    },
    registry::{BlockRegistry, BlockStateId},
};
use horizon_core::{
    density::{DensitySampler, SampleError, SamplerContext},
    noise::DensityVolume,
    position::ChunkPos,
    random::PositionalRandom,
    ticks::ProtoChunkTicks,
};
use std::{
    cell::RefCell,
    io,
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Default)]
struct DensityScratch {
    density: Vec<f32>,
    gt_bits: Vec<u64>,
    le_bits: Vec<u64>,
}

thread_local! {
    static SCRATCH_DENSITY: RefCell<DensityScratch> = const {
        RefCell::new(DensityScratch {
            density: Vec::new(),
            gt_bits: Vec::new(),
            le_bits: Vec::new(),
        })
    };
}

pub(crate) fn release_scratch() {
    let _ = SCRATCH_DENSITY.try_with(|scratch| {
        if let Ok(mut guard) = scratch.try_borrow_mut() {
            *guard = DensityScratch::default();
        }
    });
}

/// Behavior and resolved tags for every state in the chunk's immutable registry.
pub trait TerrainBlockStates {
    type State: HeightmapState;
    fn heightmap_state(&self, id: BlockStateId) -> Self::State;
}

pub trait TerrainAquifer {
    /// Whether all non-positive densities give the same answer at a fixed position.
    fn sign_only(&self) -> bool {
        false
    }
    fn compute_substance(
        &mut self,
        context: &mut SamplerContext,
        position: [i32; 3],
        density: f64,
    ) -> Result<Option<BlockStateId>, AquiferError>;
    fn should_schedule_fluid_update(&self) -> bool;
    /// The y above which every non-positive density is the aquifer's air. The
    /// fill skips those blocks without asking the aquifer; `None` keeps the
    /// per-block call for aquifers whose global fluid can vary with x/z.
    fn air_above_y(&self) -> Option<i32> {
        None
    }
    /// The fill decided this block without the aquifer (positive density or air
    /// above its skip height). Both old paths cleared the pending fluid update.
    fn note_skipped(&mut self) {}
}
impl<P: FluidPicker> TerrainAquifer for DisabledAquifer<P> {
    fn sign_only(&self) -> bool {
        true
    }
    fn compute_substance(
        &mut self,
        _: &mut SamplerContext,
        position: [i32; 3],
        density: f64,
    ) -> Result<Option<BlockStateId>, AquiferError> {
        Ok(DisabledAquifer::compute_substance(self, position, density))
    }
    fn should_schedule_fluid_update(&self) -> bool {
        false
    }
}
impl<P: FluidPicker, F: PositionalRandom, B: AquiferBlockStates> TerrainAquifer
    for NoiseBasedAquifer<P, F, B>
{
    fn compute_substance(
        &mut self,
        context: &mut SamplerContext,
        position: [i32; 3],
        density: f64,
    ) -> Result<Option<BlockStateId>, AquiferError> {
        NoiseBasedAquifer::compute_substance(self, context, position, density)
    }
    fn should_schedule_fluid_update(&self) -> bool {
        NoiseBasedAquifer::should_schedule_fluid_update(self)
    }
    fn air_above_y(&self) -> Option<i32> {
        NoiseBasedAquifer::air_above_y(self)
    }
    fn note_skipped(&mut self) {
        NoiseBasedAquifer::note_skipped(self);
    }
}

#[derive(Debug)]
pub enum TerrainError {
    Storage(io::Error),
    Heightmap(HeightmapError),
    Sample(SampleError),
    Aquifer(AquiferError),
    MissingAir,
    InvalidState,
    InvalidVolume,
    OutsideBuildHeight,
}
impl std::fmt::Display for TerrainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for TerrainError {}
impl From<io::Error> for TerrainError {
    fn from(value: io::Error) -> Self {
        Self::Storage(value)
    }
}
impl From<HeightmapError> for TerrainError {
    fn from(value: HeightmapError) -> Self {
        Self::Heightmap(value)
    }
}
impl From<SampleError> for TerrainError {
    fn from(value: SampleError) -> Self {
        Self::Sample(value)
    }
}
impl From<AquiferError> for TerrainError {
    fn from(value: AquiferError) -> Self {
        Self::Aquifer(value)
    }
}

/// Resident registry-backed sections, optional heightmaps and ordered per-section
/// fluid postprocessing offsets for the noise and surface generation stages.
pub struct TerrainChunk<'r, B: TerrainBlockStates> {
    stage: PreLightChunkStage,
    below_zero_retrogen: Option<crate::retrogen::BelowZeroRetrogen>,
    position: ChunkPos,
    blocks: TerrainBlocks<'r, B>,
    heightmaps: [Option<Heightmap>; 6],
    postprocessing: Vec<Vec<u16>>,
    block_ticks: ProtoChunkTicks,
    fluid_ticks: ProtoChunkTicks,
}
/// The persisted generation statuses before lighting initialization. This models
/// status-dependent storage and upgrade cleanup, not scheduling, lighting or
/// save-dirty notifications.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreLightChunkStage {
    #[default]
    Empty,
    StructureStarts,
    StructureReferences,
    NoiseBiomes,
    Biomes,
    Terrain,
    Features,
}
impl PreLightChunkStage {
    pub const ALL: [Self; 7] = [
        Self::Empty,
        Self::StructureStarts,
        Self::StructureReferences,
        Self::NoiseBiomes,
        Self::Biomes,
        Self::Terrain,
        Self::Features,
    ];
    pub fn status(self) -> crate::chunk_status::ChunkStatus {
        use crate::chunk_status::ChunkStatus;
        match self {
            Self::Empty => ChunkStatus::Empty,
            Self::StructureStarts => ChunkStatus::StructureStarts,
            Self::StructureReferences => ChunkStatus::StructureReferences,
            Self::NoiseBiomes => ChunkStatus::NoiseBiomes,
            Self::Biomes => ChunkStatus::Biomes,
            Self::Terrain => ChunkStatus::Terrain,
            Self::Features => ChunkStatus::Features,
        }
    }
    pub fn name(self) -> &'static str {
        self.status().name().strip_prefix("minecraft:").unwrap()
    }
    pub fn heightmaps(self) -> &'static [HeightmapType] {
        self.status().heightmaps()
    }
}
struct TerrainBlocks<'r, B: TerrainBlockStates> {
    min_y: i32,
    height: i32,
    sections: Vec<BlockSection<'r>>,
    non_air: Vec<u16>,
    registry: &'r BlockRegistry,
    properties: B,
    air: BlockStateId,
    void_air: BlockStateId,
    /// Last `stage_heightmaps_opaque` result packed as
    /// `(state id << 2) | (stage << 1) | result` (0 = empty): the surface
    /// walk asks it for the same fill block at every column. An atomic,
    /// not a lock: readers take `&self`, a chunk must stay `Sync` for
    /// `OldWorld`, and a raced store writes the same deterministic value.
    opaque_cache: AtomicU64,
}
impl<B: TerrainBlockStates> HeightmapChunk for TerrainBlocks<'_, B> {
    type State = B::State;
    fn min_y(&self) -> i32 {
        self.min_y
    }
    fn height(&self) -> i32 {
        self.height
    }
    fn highest_section_y(&self) -> i32 {
        self.non_air
            .iter()
            .rposition(|&count| count != 0)
            .map_or(self.min_y, |i| self.min_y + i as i32 * 16)
    }
    fn block_state(&self, x: i32, y: i32, z: i32) -> B::State {
        self.properties.heightmap_state(self.block(x, y, z))
    }
    fn uniform_section(&self, section_y: i32) -> Option<B::State> {
        let section = self.section_index(section_y)?;
        if self.non_air[section] == 0 {
            Some(self.properties.heightmap_state(self.air))
        } else {
            self.sections[section]
                .uniform_state()
                .map(|state| self.properties.heightmap_state(state))
        }
    }
    fn section_palette_ids<'a>(
        &'a self,
        section_y: i32,
        palette: &mut Vec<B::State>,
    ) -> Option<SectionIds<'a>> {
        let section = self.section_index(section_y)?;
        if self.non_air[section] == 0 {
            return None;
        }
        let (bits, words, raw_palette, counts) = self.sections[section].packed_palette()?;
        palette.clear();
        palette.reserve(raw_palette.len());
        // Dead palette slots (`count == 0`) are never referenced in `words`; mapping them to `air`
        // prevents stale slots from defeating whole-section opacity skipping.
        for (&id, &count) in raw_palette.iter().zip(counts) {
            let state = if count == 0 { self.air } else { id };
            palette.push(self.properties.heightmap_state(state));
        }
        Some(SectionIds::Packed { bits, words })
    }
}
impl<B: TerrainBlockStates> TerrainBlocks<'_, B> {
    #[inline]
    fn section_index(&self, y: i32) -> Option<usize> {
        // `min_y` and `height` are validated by `Heightmap::new` (-2032..=2031,
        // 16..=4064), so `y.wrapping_sub(min_y) as u32 < height as u32` holds
        // for all `y: i32` iff `min_y <= y < min_y + height`.
        let dy = y.wrapping_sub(self.min_y) as u32;
        (dy < self.height as u32).then_some((dy >> 4) as usize)
    }
    #[inline]
    fn block(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        let Some(section) = self.section_index(y) else {
            return self.void_air;
        };
        if self.non_air[section] == 0 {
            return self.air;
        }
        self.sections[section].state(local_index(x, y, z))
    }
    /// Every state of section `index` in `local_index` order, as `block`
    /// reads them one by one.
    fn section_states(&self, index: usize, out: &mut [u32; 4096]) {
        if self.non_air[index] == 0 {
            out.fill(self.air.0);
        } else {
            self.sections[index].fill_states(out);
        }
    }
}
#[inline]
fn local_index(x: i32, y: i32, z: i32) -> usize {
    (((y & 15) << 8) | ((z & 15) << 4) | (x & 15)) as usize
}

/// `TerrainChunk::worldgen_column_bounds`, indexed by `HeightmapType`.
pub(crate) type ColumnBounds = [i32; HeightmapType::ALL.len()];

impl<'r, B: TerrainBlockStates> TerrainChunk<'r, B> {
    /// Its heap bytes by part (`horizon-ctl memory`; scheduled ticks not
    /// counted): packed block storage, the sections' palettes and lists,
    /// heightmaps, and the rest (post-processing marks, non-air counts).
    pub fn heap_bytes(&self) -> [usize; 4] {
        let blocks = &self.blocks;
        let [mut storage, mut lists] = [
            0,
            blocks.sections.capacity() * std::mem::size_of::<BlockSection<'_>>(),
        ];
        for section in &blocks.sections {
            let [s, l] = section.heap_bytes();
            storage += s;
            lists += l;
        }
        [
            storage,
            lists,
            self.heightmaps
                .iter()
                .flatten()
                .map(Heightmap::heap_bytes)
                .sum(),
            blocks.non_air.capacity() * std::mem::size_of::<u16>()
                + self.postprocessing.capacity() * std::mem::size_of::<Vec<u16>>()
                + self
                    .postprocessing
                    .iter()
                    .map(|p| p.capacity() * std::mem::size_of::<u16>())
                    .sum::<usize>(),
        ]
    }
    /// How many of its sections pack their blocks at each bit width (index
    /// = bits, 0 = a single state).
    pub fn storage_bits(&self) -> [usize; 16] {
        let mut bits = [0; 16];
        for section in &self.blocks.sections {
            bits[usize::from(section.storage_bits()).min(15)] += 1;
        }
        bits
    }
    pub fn new(
        position: ChunkPos,
        min_y: i32,
        height: i32,
        registry: &'r BlockRegistry,
        properties: B,
    ) -> Result<Self, TerrainError> {
        // Share the heightmap's supported range and fail before allocating sections.
        Heightmap::new(HeightmapType::WorldSurfaceWg, min_y, height)?;
        let air = registry
            .default_state("minecraft:air")
            .ok_or(TerrainError::MissingAir)?;
        let void_air = registry
            .default_state("minecraft:void_air")
            .ok_or(TerrainError::MissingAir)?;
        let section_count = (height / 16) as usize;
        let sections = (0..section_count)
            .map(|_| BlockSection::uniform(air, registry))
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Self {
            stage: PreLightChunkStage::Empty,
            below_zero_retrogen: None,
            position,
            blocks: TerrainBlocks {
                min_y,
                height,
                sections,
                non_air: vec![0; section_count],
                registry,
                properties,
                air,
                void_air,
                opaque_cache: AtomicU64::new(0),
            },
            heightmaps: std::array::from_fn(|_| None),
            postprocessing: vec![Vec::new(); section_count],
            block_ticks: ProtoChunkTicks::default(),
            fluid_ticks: ProtoChunkTicks::default(),
        })
    }
    pub(crate) fn registry(&self) -> &BlockRegistry {
        self.blocks.registry
    }
    /// The indexes of the sections holding a block other than air
    /// (`LevelChunkSection.hasOnlyAir`, negated).
    pub fn filled_sections(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.blocks.non_air.len()).filter(|&i| self.blocks.non_air[i] != 0)
    }
    pub fn highest_filled_section_index(&self) -> Option<usize> {
        self.blocks.non_air.iter().rposition(|&count| count != 0)
    }
    pub fn block_properties(&self, state: BlockStateId) -> B::State {
        self.blocks.properties.heightmap_state(state)
    }
    /// The chunk's default air state (`Blocks.AIR.defaultBlockState`).
    pub fn air_state(&self) -> BlockStateId {
        self.blocks.air
    }
    pub fn same_block(&self, left: BlockStateId, right: BlockStateId) -> bool {
        self.blocks
            .registry
            .state(left)
            .zip(self.blocks.registry.state(right))
            .is_some_and(|(left, right)| left.name == right.name)
    }
    pub fn generation_stage(&self) -> PreLightChunkStage {
        self.stage
    }
    /// Retained old terrain may already have completed stages that the new
    /// below-zero generation has not reached. Biome reads use this status.
    pub fn highest_generated_status(&self) -> crate::chunk_status::ChunkStatus {
        self.below_zero_retrogen
            .as_ref()
            .map_or(self.stage.status(), |data| {
                self.stage.status().max(data.target_status())
            })
    }
    /// Changing status alone does not prime or clear any heightmaps, and does
    /// not clear installed upgrade metadata: 26.4's persisted-status assignment
    /// is a plain store. Completion cleanup lives in
    /// [`Self::update_retro_gen_status`], as in vanilla scheduling.
    pub fn set_generation_stage(&mut self, stage: PreLightChunkStage) {
        self.stage = stage;
    }
    /// `ProtoChunk.updateRetroGenStatus`: advance a status through the upgrade
    /// target, clearing the metadata once the target is reached.
    pub fn update_retro_gen_status(
        &mut self,
        status: crate::chunk_status::ChunkStatus,
    ) -> crate::chunk_status::ChunkStatus {
        let Some(data) = self.below_zero_retrogen.as_ref() else {
            return status;
        };
        let next = data.next_status(status);
        if next >= data.target_status() {
            self.below_zero_retrogen = None;
        }
        next
    }
    pub fn below_zero_retrogen(&self) -> Option<&crate::retrogen::BelowZeroRetrogen> {
        self.below_zero_retrogen.as_ref()
    }
    /// Installation alone does not compare the target with the current status.
    /// Completion cleanup happens in [`Self::update_retro_gen_status`].
    pub fn set_below_zero_retrogen(&mut self, data: Option<crate::retrogen::BelowZeroRetrogen>) {
        self.below_zero_retrogen = data;
    }
    pub fn is_upgrading(&self) -> bool {
        self.below_zero_retrogen.is_some()
    }
    /// Generation minimum Y and height. Storage bounds remain unchanged.
    pub fn height_for_generation(&self) -> (i32, i32) {
        if self.is_upgrading() {
            (-64, 64)
        } else {
            (self.min_y(), self.height())
        }
    }
    /// ProtoChunk writes before lighting. The current stage selects heightmaps;
    /// missing maps are primed after existing maps are updated.
    pub fn set_block_worldgen(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        state: BlockStateId,
    ) -> Result<BlockStateId, TerrainError> {
        let Some(section) = self.blocks.section_index(y) else {
            return Ok(self.blocks.void_air);
        };
        if self.blocks.non_air[section] == 0 && state == self.blocks.air {
            return Ok(state);
        }
        let (previous, properties) = self.set_block_raw_props(x, y, z, state)?;
        let (lx, lz) = (x & 15, z & 15);
        let mut missing = [HeightmapType::WorldSurfaceWg; 6];
        let mut missing_len = 0usize;
        for &kind in self.stage.heightmaps() {
            match self.heightmaps[kind as usize].as_mut() {
                // `Heightmap::update` would return at once: `set_block_raw`
                // already validated `state` against the registry.
                Some(map) if map.below_update(&self.blocks, lx, y, lz) => {}
                Some(map) => {
                    map.update(&self.blocks, lx, y, lz, properties)?;
                }
                None => {
                    missing[missing_len] = kind;
                    missing_len += 1;
                }
            }
        }
        if missing_len > 0 {
            self.prime_heightmaps(&missing[..missing_len])?;
        }
        Ok(previous)
    }
    /// Per stage heightmap (indexed by `HeightmapType`), the highest y at
    /// which a write cannot change it in column `x`, `z`: its first available
    /// y - 2 (`Heightmap::update`). `None` when a stage map is missing.
    pub(crate) fn worldgen_column_bounds(&self, x: i32, z: i32) -> Option<ColumnBounds> {
        let mut bounds = [i32::MAX; HeightmapType::ALL.len()];
        for &kind in self.stage.heightmaps() {
            bounds[kind as usize] = self
                .heightmap(kind)?
                .first_available(x & 15, z & 15)
                .ok()?
                .wrapping_sub(2);
        }
        Some(bounds)
    }
    /// `set_block_worldgen` for writes in one column, with that column's
    /// `worldgen_column_bounds`: updates at or below a map's bound, which
    /// change nothing, are not made. Refreshes `bounds` when a map changes.
    pub(crate) fn set_block_worldgen_column(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        state: BlockStateId,
        bounds: &mut Option<ColumnBounds>,
    ) -> Result<BlockStateId, TerrainError> {
        let Some(limits) = bounds else {
            // A missing map is primed by the general path.
            let previous = self.set_block_worldgen(x, y, z, state)?;
            *bounds = self.worldgen_column_bounds(x, z);
            return Ok(previous);
        };
        let Some(section) = self.blocks.section_index(y) else {
            return Ok(self.blocks.void_air);
        };
        if self.blocks.non_air[section] == 0 && state == self.blocks.air {
            return Ok(state);
        }
        // `BlockSection::set` rejects a state outside the registry first.
        let (previous, properties) = self.set_block_raw_props(x, y, z, state)?;
        let (x, z) = (x & 15, z & 15);
        for &kind in self.stage.heightmaps() {
            if y <= limits[kind as usize] {
                continue;
            }
            let map = self.heightmaps[kind as usize]
                .as_mut()
                .expect("bounds are taken from present maps");
            if map.update(&self.blocks, x, y, z, properties)? {
                limits[kind as usize] = map.first_available(x, z)?.wrapping_sub(2);
            }
        }
        Ok(previous)
    }
    /// Whether writing `state` at every y of a run changes the stage's
    /// heightmaps as writing it at the run's top y alone does: an opaque block
    /// raises a map only at the y written (`Heightmap::update` returns below
    /// `first_available - 2`), and no fluid waits for post-processing.
    pub(crate) fn stage_heightmaps_opaque(&self, state: BlockStateId) -> bool {
        let stage = self.stage as u64;
        let packed = (u64::from(state.0) << 2) | (stage << 1);
        let cached = self.blocks.opaque_cache.load(Ordering::Relaxed);
        if cached == packed || cached == packed | 1 {
            return cached & 1 == 1;
        }
        let properties = self.blocks.properties.heightmap_state(state);
        let result = !properties.has_fluid()
            && self
                .stage
                .heightmaps()
                .iter()
                .all(|&kind| kind.is_opaque(properties));
        self.blocks
            .opaque_cache
            .store(packed | u64::from(result), Ordering::Relaxed);
        result
    }
    /// Move this chunk `[dx, dz]` chunks with its scheduled ticks (a chunk standing in for an
    /// alias of itself); the blocks are stored by local position and stay.
    pub(crate) fn shift_chunks(&mut self, [dx, dz]: [i32; 2]) {
        self.position = ChunkPos::new(self.position.x + dx, self.position.z + dz);
        self.block_ticks.shift([dx * 16, dz * 16]);
        self.fluid_ticks.shift([dx * 16, dz * 16]);
    }
    pub fn position(&self) -> ChunkPos {
        self.position
    }
    pub fn min_y(&self) -> i32 {
        self.blocks.min_y
    }
    pub fn height(&self) -> i32 {
        self.blocks.height
    }
    pub fn highest_section_y(&self) -> i32 {
        self.blocks.highest_section_y()
    }
    /// ProtoChunk reads collapse an all-air section to its default AIR state.
    #[inline]
    pub fn block(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        self.blocks.block(x, y, z)
    }
    /// The states of the 16-block section starting at block `y` (a multiple
    /// of 16 inside this chunk), in `(y << 8) | (z << 4) | x` order, read in
    /// one pass; false (and `out` untouched) when `y` is not such a start.
    pub fn section_states(&self, y: i32, out: &mut [u32; 4096]) -> bool {
        match self.blocks.section_index(y) {
            Some(index) if y & 15 == 0 => {
                self.blocks.section_states(index, out);
                true
            }
            _ => false,
        }
    }
    /// `FeatureWorld::scan_column` in this chunk: an all-air section is
    /// tested once, a mixed one read without looking the section up per block.
    pub fn scan_column(
        &self,
        [x, mut y, z]: [i32; 3],
        step: i32,
        mut limit: i32,
        mut keep: impl FnMut(BlockStateId) -> bool,
    ) -> i32 {
        debug_assert!(step == 1 || step == -1);
        let blocks = &self.blocks;
        while limit > 0 {
            let Some(section) = blocks.section_index(y) else {
                if !keep(blocks.void_air) {
                    return y;
                }
                y = y.wrapping_add(step);
                limit -= 1;
                continue;
            };
            // Blocks from y to this section's end in the walk's direction.
            let within = (y - blocks.min_y) & 15;
            let run = if step > 0 { 16 - within } else { within + 1 }.min(limit);
            limit -= run;
            if blocks.non_air[section] == 0 {
                if !keep(blocks.air) {
                    return y;
                }
                y = y.wrapping_add(step * run);
                continue;
            }
            let storage = &blocks.sections[section];
            for _ in 0..run {
                if !keep(storage.state(local_index(x, y, z))) {
                    return y;
                }
                y = y.wrapping_add(step);
            }
        }
        y
    }
    /// The blocks of column `x`, `z` from `low` up to `high`, as
    /// `visit(state, count)` runs: an all-air or one-state section's part at
    /// once, a mixed section's blocks one by one from its storage. The same
    /// states `block` reads.
    pub(crate) fn column_runs(
        &self,
        x: i32,
        z: i32,
        low: i32,
        high: i32,
        mut visit: impl FnMut(BlockStateId, usize),
    ) {
        let blocks = &self.blocks;
        let mut y = low;
        while y <= high {
            let Some(section) = blocks.section_index(y) else {
                visit(blocks.void_air, 1);
                if y == high {
                    break;
                }
                y += 1;
                continue;
            };
            // To this section's top, or `high`.
            let end = y.wrapping_add(15 - ((y - blocks.min_y) & 15)).min(high);
            let run = (end - y + 1) as usize;
            if blocks.non_air[section] == 0 {
                visit(blocks.air, run);
            } else if let Some(state) = blocks.sections[section].uniform_state() {
                visit(state, run);
            } else {
                let storage = &blocks.sections[section];
                // `local_index(x, y, z)` for y ascending inside this section:
                // its y field steps by `1 << 8` and never wraps (the run ends
                // at the section top at the latest).
                let mut index = local_index(x, y, z);
                for _ in y..=end {
                    visit(storage.state(index), 1);
                    index += 1 << 8;
                }
            }
            if end == i32::MAX {
                break;
            }
            y = end + 1;
        }
    }
    pub fn section(&self, index: usize) -> Option<&BlockSection<'r>> {
        self.blocks.sections.get(index)
    }
    pub fn heightmap(&self, kind: HeightmapType) -> Option<&Heightmap> {
        self.heightmaps[kind as usize].as_ref()
    }
    pub fn block_ticks(&self) -> &ProtoChunkTicks {
        &self.block_ticks
    }
    pub fn block_ticks_mut(&mut self) -> &mut ProtoChunkTicks {
        &mut self.block_ticks
    }
    pub fn fluid_ticks(&self) -> &ProtoChunkTicks {
        &self.fluid_ticks
    }
    pub fn fluid_ticks_mut(&mut self) -> &mut ProtoChunkTicks {
        &mut self.fluid_ticks
    }
    pub fn postprocessing(&self) -> &[Vec<u16>] {
        &self.postprocessing
    }

    pub fn ensure_heightmap(&mut self, kind: HeightmapType) -> &mut Heightmap {
        self.heightmaps[kind as usize].get_or_insert_with(|| {
            Heightmap::new(kind, self.blocks.min_y, self.blocks.height)
                .expect("validated chunk range")
        })
    }
    /// Forget the given heightmaps: the next read primes them again from the
    /// blocks then present. The noise terrain fill writes sections directly,
    /// so its worldgen (`*_WG`) maps are dropped at the end of the terrain
    /// stage: vanilla primes them lazily, on the first decoration query, over
    /// every block placed by then (ChunkAccess.getHeightmap). A superflat
    /// world's layers go through `setBlockState` instead, which maintains the
    /// `*_WG` maps during the terrain stage, so they are not dropped.
    pub fn drop_heightmaps(&mut self, kinds: &[HeightmapType]) {
        for &kind in kinds {
            self.heightmaps[kind as usize] = None;
        }
    }
    /// Section write only. The caller chooses which generation-stage maps to update.
    pub fn set_block_raw(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        state: BlockStateId,
    ) -> Result<BlockStateId, TerrainError> {
        let section = self
            .blocks
            .section_index(y)
            .ok_or(TerrainError::OutsideBuildHeight)?;
        let old = self.blocks.sections[section].set(local_index(x, y, z), state)?;
        // Rewriting the same state cannot change the non-air count.
        if old != state {
            let old_air = self.blocks.properties.heightmap_state(old).is_air();
            let new_air = self.blocks.properties.heightmap_state(state).is_air();
            if old_air && !new_air {
                self.blocks.non_air[section] += 1;
            } else if !old_air && new_air {
                self.blocks.non_air[section] -= 1;
            }
        }
        Ok(old)
    }
    /// `set_block_raw`, also resolving the new state's properties for
    /// callers that need them for the heightmaps anyway: after the section
    /// write validates `state`, the same lookup serves both instead of two.
    fn set_block_raw_props(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        state: BlockStateId,
    ) -> Result<(BlockStateId, B::State), TerrainError> {
        let section = self
            .blocks
            .section_index(y)
            .ok_or(TerrainError::OutsideBuildHeight)?;
        let old = self.blocks.sections[section].set(local_index(x, y, z), state)?;
        let state_props = self.blocks.properties.heightmap_state(state);
        if old != state {
            let old_air = self.blocks.properties.heightmap_state(old).is_air();
            if old_air && !state_props.is_air() {
                self.blocks.non_air[section] += 1;
            } else if !old_air && state_props.is_air() {
                self.blocks.non_air[section] -= 1;
            }
        }
        Ok((old, state_props))
    }
    /// Write a vertical run of one non-air state from `y_top` downward, all
    /// inside the chunk. Returns how many blocks changed from air; section
    /// non-air counts are updated here and the caller owns the heightmaps.
    pub fn fill_solid_run(
        &mut self,
        x: i32,
        y_top: i32,
        z: i32,
        len: i32,
        state: BlockStateId,
    ) -> Result<u16, TerrainError> {
        let air = self.blocks.air;
        let mut added = 0u16;
        let mut top = y_top;
        let mut left = len;
        while left > 0 {
            let section = self
                .blocks
                .section_index(top)
                .ok_or(TerrainError::OutsideBuildHeight)?;
            let local_top = top & 15;
            let take = (local_top + 1).min(left);
            let local_start = local_top - take + 1;
            let now = self.blocks.sections[section].fill_run(
                x & 15,
                local_start,
                z & 15,
                take,
                state,
                air,
            )?;
            self.blocks.non_air[section] = self.blocks.non_air[section].saturating_add(now);
            added = added.saturating_add(now);
            top -= take;
            left -= take;
        }
        Ok(added)
    }
    pub fn update_heightmap(
        &mut self,
        kind: HeightmapType,
        x: i32,
        y: i32,
        z: i32,
        state: BlockStateId,
    ) -> Result<bool, TerrainError> {
        if self.blocks.registry.state(state).is_none() {
            return Err(TerrainError::InvalidState);
        }
        self.ensure_heightmap(kind);
        let state = self.blocks.properties.heightmap_state(state);
        Ok(self.heightmaps[kind as usize]
            .as_mut()
            .unwrap()
            .update(&self.blocks, x, y, z, state)?)
    }
    pub fn prime_heightmaps(&mut self, kinds: &[HeightmapType]) -> Result<(), TerrainError> {
        // Snapshot before `ensure_heightmap` creates empty maps: only a final
        // map absent at entry may copy a twin that already existed at entry,
        // so a twin created by this call (empty) is never copied.
        let absent: [bool; 6] = std::array::from_fn(|i| self.heightmaps[i].is_none());
        let pre_terrain = self.stage.status() < crate::chunk_status::ChunkStatus::Terrain;
        let mut order = [0usize; 6];
        let mut len = 0usize;
        for &kind in kinds {
            self.ensure_heightmap(kind);
            let key = kind as usize;
            if !order[..len].contains(&key) {
                order[len] = key;
                len += 1;
            }
        }
        if len == 0 {
            return Ok(());
        }
        // `WorldSurface`/`OceanFloor` share their opaque predicates with the
        // WG twins, which `set_block_worldgen` maintains at every pre-Terrain
        // stage. Copy those words instead of rescanning; every other map, and
        // these maps at/after Terrain (where the twins go stale), scan. The
        // 48-word buffer covers the widest map `Heightmap::new` admits
        // (4064 high: 12 bits x 256 columns / 64).
        let mut scan_order = [0usize; 6];
        let mut scan_len = 0usize;
        for &key in &order[..len] {
            let twin = match HeightmapType::ALL[key] {
                HeightmapType::WorldSurface => Some(HeightmapType::WorldSurfaceWg as usize),
                HeightmapType::OceanFloor => Some(HeightmapType::OceanFloorWg as usize),
                _ => None,
            };
            let mut copied = false;
            if let Some(twin) = twin.filter(|&twin| {
                pre_terrain && absent[key] && !absent[twin] && !order[..len].contains(&twin)
            }) {
                let mut words = [0u64; 48];
                let twin_map = self.heightmaps[twin].take().unwrap();
                let src_len = twin_map.raw_data().len();
                let can_copy = src_len <= words.len()
                    && self.heightmaps[key].as_ref().unwrap().raw_data().len() == src_len;
                if can_copy {
                    words[..src_len].copy_from_slice(twin_map.raw_data());
                }
                self.heightmaps[twin] = Some(twin_map);
                if can_copy {
                    self.heightmaps[key]
                        .as_mut()
                        .unwrap()
                        .set_raw_data(&self.blocks, &words[..src_len])?;
                    copied = true;
                }
            }
            if !copied {
                scan_order[scan_len] = key;
                scan_len += 1;
            }
        }
        let mut slots = self.heightmaps.each_mut().map(Option::as_mut);
        match scan_len {
            0 => {}
            1 => Heightmap::prime(&self.blocks, &mut [slots[scan_order[0]].take().unwrap()])?,
            2 => Heightmap::prime(
                &self.blocks,
                &mut [
                    slots[scan_order[0]].take().unwrap(),
                    slots[scan_order[1]].take().unwrap(),
                ],
            )?,
            3 => Heightmap::prime(
                &self.blocks,
                &mut [
                    slots[scan_order[0]].take().unwrap(),
                    slots[scan_order[1]].take().unwrap(),
                    slots[scan_order[2]].take().unwrap(),
                ],
            )?,
            4 => Heightmap::prime(
                &self.blocks,
                &mut [
                    slots[scan_order[0]].take().unwrap(),
                    slots[scan_order[1]].take().unwrap(),
                    slots[scan_order[2]].take().unwrap(),
                    slots[scan_order[3]].take().unwrap(),
                ],
            )?,
            5 => Heightmap::prime(
                &self.blocks,
                &mut [
                    slots[scan_order[0]].take().unwrap(),
                    slots[scan_order[1]].take().unwrap(),
                    slots[scan_order[2]].take().unwrap(),
                    slots[scan_order[3]].take().unwrap(),
                    slots[scan_order[4]].take().unwrap(),
                ],
            )?,
            _ => Heightmap::prime(
                &self.blocks,
                &mut [
                    slots[scan_order[0]].take().unwrap(),
                    slots[scan_order[1]].take().unwrap(),
                    slots[scan_order[2]].take().unwrap(),
                    slots[scan_order[3]].take().unwrap(),
                    slots[scan_order[4]].take().unwrap(),
                    slots[scan_order[5]].take().unwrap(),
                ],
            )?,
        }
        Ok(())
    }
    /// Before replaying a saved chunk's `PostProcessing` lists.
    pub fn clear_postprocessing(&mut self) {
        self.postprocessing.iter_mut().for_each(Vec::clear);
    }
    /// Preserves duplicates and insertion order, as ProtoChunk does.
    pub fn mark_postprocessing(&mut self, x: i32, y: i32, z: i32) {
        if let Some(section) = self.blocks.section_index(y) {
            self.postprocessing[section]
                .push(((x & 15) | ((y & 15) << 4) | ((z & 15) << 8)) as u16);
        }
    }
}

/// Evaluate final density in bulk before writes, then visit X/Z/descending Y,
/// matching 26.4 `ChunkTerrainBuilder.fillChunk`/`fillColumn` (also the order
/// in which fluid cells are marked for post-processing).
/// The aquifer and final density must share this already prepared sampler context.
/// Failures retain earlier writes and aquifer/cache state; there is no rollback.
/// Regular gameplay only: developer preliminary-surface markers are not applied.
pub fn fill_noise<B: TerrainBlockStates>(
    chunk: &mut TerrainChunk<'_, B>,
    volume: DensityVolume,
    final_density: &dyn DensitySampler,
    context: &mut SamplerContext,
    aquifer: &mut (impl TerrainAquifer + ?Sized),
    default_block: BlockStateId,
) -> Result<(), TerrainError> {
    let size = volume.size();
    let mut run_with = |scratch: &mut DensityScratch| {
        if scratch.density.len() < size {
            scratch.density.resize(size, 0.0);
        }
        scratch.density[..size].fill(0.0);
        fill_noise_inner(
            chunk,
            volume,
            final_density,
            context,
            aquifer,
            default_block,
            scratch,
            size,
        )
    };
    match SCRATCH_DENSITY.try_with(|cell| {
        cell.try_borrow_mut()
            .map(|mut scratch| run_with(&mut scratch))
    }) {
        Ok(Ok(res)) => res,
        _ => {
            let mut local = DensityScratch::default();
            run_with(&mut local)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_noise_inner<B: TerrainBlockStates>(
    chunk: &mut TerrainChunk<'_, B>,
    volume: DensityVolume,
    final_density: &dyn DensitySampler,
    context: &mut SamplerContext,
    aquifer: &mut (impl TerrainAquifer + ?Sized),
    default_block: BlockStateId,
    scratch: &mut DensityScratch,
    size: usize,
) -> Result<(), TerrainError> {
    let [sx, sy, sz] = volume.sizes();
    let [bx, by, bz] = volume.minimum();
    if sx != 16
        || sz != 16
        || volume.steps() != [1; 3]
        || bx != chunk.position.x.wrapping_shl(4)
        || bz != chunk.position.z.wrapping_shl(4)
        || by < chunk.min_y()
        || i64::from(by) + sy as i64 > i64::from(chunk.min_y()) + i64::from(chunk.height())
        || chunk.blocks.registry.state(default_block).is_none()
    {
        return Err(TerrainError::InvalidVolume);
    }
    chunk.ensure_heightmap(HeightmapType::OceanFloorWg);
    chunk.ensure_heightmap(HeightmapType::WorldSurfaceWg);
    let air_above = aquifer.air_above_y();
    let limit = if aquifer.sign_only() {
        i32::MIN
    } else {
        air_above.unwrap_or(i32::MAX)
    };
    let density = &mut scratch.density[..size];
    context.sample_terrain(final_density, density, volume, limit)?;
    let default_props = chunk.blocks.properties.heightmap_state(default_block);
    // A non-air, non-fluid default block may be written as a run without asking
    // the aquifer or touching the heightmap below the run's top.
    let air_block = chunk.blocks.air;
    let solid_runs = default_block != air_block && !default_props.has_fluid();
    let need_le = air_above.is_some_and(|lim| i64::from(by) + sy as i64 - 1 > i64::from(lim));
    // Pre-classify chunk density signs in one SIMD pass (dispatched once per chunk via Wisdom).
    // On `Isa::Scalar`, skip building the bitsets so scalar mode stays zero-overhead vs direct scans.
    let scan_isa = if (solid_runs || need_le) && size >= 64 {
        super::density_scan::sign_classify_isa()
    } else {
        horizon_simd::Isa::Scalar
    };
    let use_simd_bits = scan_isa != horizon_simd::Isa::Scalar;
    let bit_words = size.div_ceil(64);
    let use_gt_bits = use_simd_bits && solid_runs;
    let use_le_bits = use_simd_bits && need_le;
    if use_gt_bits && use_le_bits {
        if scratch.gt_bits.len() < bit_words {
            scratch.gt_bits.resize(bit_words, 0);
        }
        if scratch.le_bits.len() < bit_words {
            scratch.le_bits.resize(bit_words, 0);
        }
        super::density_scan::classify_gt_and_le_zero_with_isa(
            scan_isa,
            &scratch.density[..size],
            &mut scratch.gt_bits[..bit_words],
            &mut scratch.le_bits[..bit_words],
        );
    } else if use_gt_bits {
        if scratch.gt_bits.len() < bit_words {
            scratch.gt_bits.resize(bit_words, 0);
        }
        super::density_scan::classify_gt_zero_with_isa(
            scan_isa,
            &scratch.density[..size],
            &mut scratch.gt_bits[..bit_words],
        );
    } else if use_le_bits {
        if scratch.le_bits.len() < bit_words {
            scratch.le_bits.resize(bit_words, 0);
        }
        super::density_scan::classify_le_zero_with_isa(
            scan_isa,
            &scratch.density[..size],
            &mut scratch.le_bits[..bit_words],
        );
    }
    let density = &scratch.density[..size];
    let gt_bits = &scratch.gt_bits;
    let le_bits = &scratch.le_bits;
    const MAPS: [HeightmapType; 2] = [HeightmapType::OceanFloorWg, HeightmapType::WorldSurfaceWg];
    let default_opaque = MAPS.map(|kind| kind.is_opaque(default_props));
    for x in 0..sx {
        let world_x = bx.wrapping_add(x as i32);
        for z in 0..sz {
            let world_z = bz.wrapping_add(z as i32);
            let col_base = (z + x * sz) * sy;
            let col_density = &density[col_base..col_base + sy];
            // Heightmap updates at or below first-available - 2 are no-ops. In a
            // top-down vertical sweep, once an opaque block updates first-available
            // to world_y + 1, all lower blocks have world_y <= bound and can be
            // skipped entirely.
            let mut bounds = MAPS.map(|kind| {
                chunk.heightmaps[kind as usize]
                    .as_ref()
                    .expect("ensured heightmap")
                    .first_available(x as i32, z as i32)
                    .map(|first| first.wrapping_sub(2))
            });
            let mut y = sy;
            while y > 0 {
                y -= 1;
                let world_y = by.wrapping_add(y as i32);
                let value = col_density[y];
                // A positive-density run is entirely the default block. Write it
                // through the section once instead of per block; the heightmap
                // only changes at the run's top.
                if solid_runs && value > 0.0 {
                    let run = if use_gt_bits {
                        super::density_scan::count_backward_ones(gt_bits, col_base + y, y + 1)
                    } else {
                        super::density_scan::count_trailing_gt_zero_scalar(col_density, y)
                    };
                    aquifer.note_skipped();
                    chunk.fill_solid_run(x as i32, world_y, z as i32, run as i32, default_block)?;
                    for (slot, kind) in MAPS.into_iter().enumerate() {
                        if let Ok(current) = bounds[slot]
                            && (world_y <= current
                                || (!default_opaque[slot] && world_y != current.wrapping_add(1)))
                        {
                            continue;
                        }
                        let map = chunk.heightmaps[kind as usize]
                            .as_mut()
                            .expect("ensured heightmap");
                        if map.update(&chunk.blocks, x as i32, world_y, z as i32, default_props)? {
                            bounds[slot] = map
                                .first_available(x as i32, z as i32)
                                .map(|first| first.wrapping_sub(2));
                        }
                    }
                    y -= run - 1;
                    continue;
                }
                // The aquifer answers `None` for positive density, which the fill
                // writes as the default block, and air above its skip/fluid level.
                // Both are decided here so the per-block call is not made at all,
                // with the same pending-update side effect the call had.
                let solid = value > 0.0;
                if solid {
                    aquifer.note_skipped();
                }
                let (state, from_aquifer) = if solid {
                    (default_block, false)
                } else if let Some(limit) = air_above.filter(|&limit| world_y > limit) {
                    // Air above the aquifer's level, and so is the run of
                    // non-positive densities below that stays above it: nothing is
                    // written for them and `note_skipped` only clears a flag, so
                    // one call covers the run. A NaN (not `<= 0.0`) ends the run and
                    // starts its own.
                    // The current cell is in the run even when it is NaN (the
                    // predicate below only extends it): `cap` more cells
                    // would reach `limit`, so at most `cap - 1` join it.
                    let cap = (i64::from(world_y) - i64::from(limit)) as usize;
                    let run = 1 + if use_le_bits {
                        if y == 0 {
                            0
                        } else {
                            super::density_scan::count_backward_ones(
                                le_bits,
                                col_base + y - 1,
                                (cap - 1).min(y),
                            )
                        }
                    } else {
                        super::density_scan::count_trailing_le_zero_scalar(col_density, y, cap - 1)
                    };
                    aquifer.note_skipped();
                    y -= run - 1;
                    continue;
                } else {
                    match aquifer.compute_substance(
                        context,
                        [world_x, world_y, world_z],
                        f64::from(value),
                    )? {
                        // The aquifer's air is the column's AIR sentinel:
                        // `fillColumn` writes nothing for it. A `None` is the
                        // SOLID sentinel instead, whose rule result (the
                        // default block here) is written even when it is air.
                        Some(state) if state == chunk.blocks.air => continue,
                        Some(state) => (state, true),
                        None => (default_block, false),
                    }
                };
                let (_, props) = chunk.set_block_raw_props(x as i32, world_y, z as i32, state)?;
                for (slot, kind) in MAPS.into_iter().enumerate() {
                    if let Ok(current) = bounds[slot]
                        && (world_y <= current
                            || (!kind.is_opaque(props) && world_y != current.wrapping_add(1)))
                    {
                        continue;
                    }
                    let map = chunk.heightmaps[kind as usize]
                        .as_mut()
                        .expect("ensured heightmap");
                    if map.update(&chunk.blocks, x as i32, world_y, z as i32, props)? {
                        bounds[slot] = map
                            .first_available(x as i32, z as i32)
                            .map(|first| first.wrapping_sub(2));
                    }
                }
                // `fillColumn` marks an aquifer substance when its pending
                // fluid update is set (whatever the state), and a rule result
                // when it contains a fluid; the two conditions are not swapped.
                let mark = if from_aquifer {
                    aquifer.should_schedule_fluid_update()
                } else {
                    props.has_fluid()
                };
                if mark {
                    chunk.mark_postprocessing(world_x, world_y, world_z);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::aquifer::FluidPicker;
    use horizon_core::density::ConstantSampler;
    use horizon_core::nbt::Tag;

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
        fn heightmap_state(&self, id: BlockStateId) -> Self::State {
            State(id.0)
        }
    }
    #[derive(Debug)]
    struct TestPicker;
    impl FluidPicker for TestPicker {
        fn compute(&self, _: [i32; 3]) -> crate::worldgen::aquifer::FluidStatus {
            crate::worldgen::aquifer::FluidStatus {
                level: -64,
                state: BlockStateId(3),
            }
        }
    }

    fn test_registry() -> BlockRegistry {
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            (
                "states",
                Tag::List(vec![
                    Tag::compound([("id", Tag::String("minecraft:air".into()))]),
                    Tag::compound([("id", Tag::String("minecraft:void_air".into()))]),
                    Tag::compound([("id", Tag::String("minecraft:stone".into()))]),
                    Tag::compound([("id", Tag::String("minecraft:water".into()))]),
                ]),
            ),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:air", Tag::Int(0)),
                    ("minecraft:void_air", Tag::Int(1)),
                    ("minecraft:stone", Tag::Int(2)),
                    ("minecraft:water", Tag::Int(3)),
                ]),
            ),
        ]))
        .unwrap()
    }

    /// A chunk standing in for an alias of itself moves with its scheduled ticks, and back.
    #[test]
    fn a_chunk_shifted_to_an_alias_takes_its_ticks_along() {
        use horizon_core::position::BlockPos;
        use horizon_core::ticks::{ScheduledTick, TickPriority, TickTypeId};
        let registry = test_registry();
        let mut chunk =
            TerrainChunk::new(ChunkPos::new(2, -1), -64, 384, &registry, Properties).unwrap();
        let tick = |x, z| ScheduledTick {
            kind: TickTypeId(1),
            pos: BlockPos::new(x, 70, z),
            trigger_tick: 0,
            priority: TickPriority::Normal,
            sub_tick_order: 0,
        };
        chunk.block_ticks_mut().schedule(tick(37, -9));
        chunk.fluid_ticks_mut().schedule(tick(40, -3));
        chunk.shift_chunks([64, -1]);
        assert_eq!(chunk.position(), ChunkPos::new(66, -2));
        let at = |t: &ProtoChunkTicks| t.scheduled_ticks()[0].pos;
        assert_eq!(
            at(chunk.block_ticks()),
            BlockPos::new(37 + 1024, 70, -9 - 16)
        );
        assert_eq!(
            at(chunk.fluid_ticks()),
            BlockPos::new(40 + 1024, 70, -3 - 16)
        );
        assert!(
            chunk
                .block_ticks()
                .has_scheduled(BlockPos::new(37 + 1024, 70, -25), TickTypeId(1))
        );
        chunk.shift_chunks([-64, 1]);
        assert_eq!(chunk.position(), ChunkPos::new(2, -1));
        assert_eq!(at(chunk.block_ticks()), BlockPos::new(37, 70, -9));
    }

    #[test]
    fn fill_noise_poisoned_scratch_does_not_leak() {
        let registry = test_registry();
        let volume = DensityVolume::new([16, 384, 16], [0, -64, 0], [1, 1, 1]).unwrap();
        let sampler = ConstantSampler(1.0);
        let mut context = SamplerContext::sparse();

        let mut chunk_clean =
            TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
        let mut aquifer_clean = DisabledAquifer::new(TestPicker, BlockStateId(0));
        fill_noise(
            &mut chunk_clean,
            volume,
            &sampler,
            &mut context,
            &mut aquifer_clean,
            BlockStateId(2),
        )
        .unwrap();

        // Deliberately poison the thread-local scratch buffers
        SCRATCH_DENSITY.with_borrow_mut(|scratch| {
            scratch.density.fill(f32::NAN);
            scratch.gt_bits.fill(u64::MAX);
            scratch.le_bits.fill(u64::MAX);
        });

        let mut chunk_poisoned =
            TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
        let mut aquifer_poisoned = DisabledAquifer::new(TestPicker, BlockStateId(0));
        fill_noise(
            &mut chunk_poisoned,
            volume,
            &sampler,
            &mut context,
            &mut aquifer_poisoned,
            BlockStateId(2),
        )
        .unwrap();

        for (sec1, sec2) in chunk_clean
            .blocks
            .sections
            .iter()
            .zip(&chunk_poisoned.blocks.sections)
        {
            for idx in 0..4096 {
                assert_eq!(sec1.get(idx).unwrap(), sec2.get(idx).unwrap());
            }
        }
        for (h1, h2) in chunk_clean
            .heightmaps
            .iter()
            .zip(&chunk_poisoned.heightmaps)
        {
            assert_eq!(
                h1.as_ref().map(|m| m.raw_data()),
                h2.as_ref().map(|m| m.raw_data())
            );
        }
    }

    #[test]
    fn prime_heightmaps_copies_wg_twins_before_terrain() {
        let registry = test_registry();
        let stone = BlockStateId(2);
        let water = BlockStateId(3);
        let air = BlockStateId(0);
        let mut copied =
            TerrainChunk::new(ChunkPos::new(0, 0), -32, 64, &registry, Properties).unwrap();
        let mut scanned =
            TerrainChunk::new(ChunkPos::new(0, 0), -32, 64, &registry, Properties).unwrap();
        let mut stale =
            TerrainChunk::new(ChunkPos::new(0, 0), -32, 64, &registry, Properties).unwrap();
        for chunk in [&mut copied, &mut scanned, &mut stale] {
            chunk.set_generation_stage(PreLightChunkStage::Biomes);
            // Stone floor to y=-10 everywhere.
            for z in 0..16 {
                for x in 0..16 {
                    for y in -32..=-10 {
                        chunk.set_block_worldgen(x, y, z, stone).unwrap();
                    }
                }
            }
            // (0,0): stone to y=0. (1,0): water at -9..=-8 over the floor.
            // (2,0): stone to y=4 then the top removed. (3,0): floor removed.
            for y in -9..=0 {
                chunk.set_block_worldgen(0, y, 0, stone).unwrap();
            }
            for y in -9..=-8 {
                chunk.set_block_worldgen(1, y, 0, water).unwrap();
            }
            for y in -9..=4 {
                chunk.set_block_worldgen(2, y, 0, stone).unwrap();
            }
            chunk.set_block_worldgen(2, 4, 0, air).unwrap();
            for y in -32..=-10 {
                chunk.set_block_worldgen(3, y, 0, air).unwrap();
            }
        }
        const FINALS: [HeightmapType; 4] = [
            HeightmapType::WorldSurface,
            HeightmapType::OceanFloor,
            HeightmapType::MotionBlocking,
            HeightmapType::MotionBlockingNoLeaves,
        ];
        copied.prime_heightmaps(&FINALS).unwrap();
        // Advancing past Terrain makes the same prime scan instead of copying.
        scanned.set_generation_stage(PreLightChunkStage::Terrain);
        scanned.prime_heightmaps(&FINALS).unwrap();
        for kind in FINALS {
            assert_eq!(
                copied.heightmap(kind).unwrap().raw_data(),
                scanned.heightmap(kind).unwrap().raw_data(),
                "{kind:?}"
            );
        }
        assert_eq!(
            copied
                .heightmap(HeightmapType::WorldSurface)
                .unwrap()
                .raw_data(),
            copied
                .heightmap(HeightmapType::WorldSurfaceWg)
                .unwrap()
                .raw_data()
        );
        assert_eq!(
            copied
                .heightmap(HeightmapType::OceanFloor)
                .unwrap()
                .raw_data(),
            copied
                .heightmap(HeightmapType::OceanFloorWg)
                .unwrap()
                .raw_data()
        );
        let first = |chunk: &TerrainChunk<'_, Properties>, kind: HeightmapType, x: i32, z: i32| {
            chunk
                .heightmap(kind)
                .unwrap()
                .first_available(x, z)
                .unwrap()
        };
        // (0,0) stone to y=0; (1,0) water over a floor topping y=-10;
        // (2,0) stone to y=3 after removing y=4; (3,0) emptied.
        assert_eq!(first(&copied, HeightmapType::WorldSurface, 0, 0), 1);
        assert_eq!(first(&copied, HeightmapType::OceanFloor, 0, 0), 1);
        assert_eq!(first(&copied, HeightmapType::WorldSurface, 1, 0), -7);
        assert_eq!(first(&copied, HeightmapType::OceanFloor, 1, 0), -9);
        assert_eq!(first(&copied, HeightmapType::MotionBlocking, 1, 0), -7);
        assert_eq!(first(&copied, HeightmapType::WorldSurface, 2, 0), 4);
        assert_eq!(first(&copied, HeightmapType::OceanFloor, 2, 0), 4);
        assert_eq!(first(&copied, HeightmapType::WorldSurface, 3, 0), -32);
        assert_eq!(first(&copied, HeightmapType::OceanFloor, 3, 0), -32);
        assert_eq!(first(&copied, HeightmapType::WorldSurface, 4, 1), -9);

        // A final map already present is re-primed by scanning, not copying:
        // a raw write the WG twin never saw is reflected.
        copied.set_block_raw(0, 20, 0, stone).unwrap();
        copied
            .prime_heightmaps(&[HeightmapType::WorldSurface])
            .unwrap();
        assert_eq!(first(&copied, HeightmapType::WorldSurface, 0, 0), 21);
        assert_eq!(first(&copied, HeightmapType::WorldSurfaceWg, 0, 0), 1);

        // At Terrain the WG twins are stale and must not be copied.
        stale.set_generation_stage(PreLightChunkStage::Terrain);
        stale.set_block_raw(0, 20, 0, stone).unwrap();
        stale.set_block_raw(3, 10, 0, stone).unwrap();
        stale
            .prime_heightmaps(&[HeightmapType::WorldSurface, HeightmapType::OceanFloor])
            .unwrap();
        assert_eq!(first(&stale, HeightmapType::WorldSurface, 0, 0), 21);
        assert_eq!(first(&stale, HeightmapType::OceanFloor, 0, 0), 21);
        assert_eq!(first(&stale, HeightmapType::WorldSurface, 3, 0), 11);
        assert_eq!(first(&stale, HeightmapType::WorldSurfaceWg, 0, 0), 1);
    }

    #[test]
    fn fill_noise_heightmap_matches_top_down_surface() {
        let registry = test_registry();
        let volume = DensityVolume::new([16, 384, 16], [0, -64, 0], [1, 1, 1]).unwrap();
        let sampler = ConstantSampler(1.0);
        let mut context = SamplerContext::sparse();

        let mut chunk =
            TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
        let mut aquifer = DisabledAquifer::new(TestPicker, BlockStateId(0));
        fill_noise(
            &mut chunk,
            volume,
            &sampler,
            &mut context,
            &mut aquifer,
            BlockStateId(2),
        )
        .unwrap();

        let ocean_floor = chunk.heightmaps[HeightmapType::OceanFloorWg as usize]
            .as_ref()
            .unwrap();
        let world_surface = chunk.heightmaps[HeightmapType::WorldSurfaceWg as usize]
            .as_ref()
            .unwrap();
        for z in 0..16 {
            for x in 0..16 {
                assert_eq!(ocean_floor.first_available(x, z).unwrap(), 320);
                assert_eq!(world_surface.first_available(x, z).unwrap(), 320);
            }
        }
    }

    /// Vanilla primes the `*_WG` heightmaps lazily, on the first decoration
    /// query, over the blocks present then (ChunkAccess.getHeightmap), so a
    /// block written during decoration before that query raises the map.
    /// Dropping the maps at the terrain stage boundary gives that snapshot:
    /// a re-prime after a later write sees the write, a stale primed map
    /// does not.
    #[test]
    fn dropped_wg_heightmap_reprimes_from_current_blocks() {
        let registry = test_registry();
        let mut chunk =
            TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
        chunk.set_block_raw(3, 10, 3, BlockStateId(2)).unwrap();
        chunk
            .prime_heightmaps(&[HeightmapType::WorldSurfaceWg, HeightmapType::MotionBlocking])
            .unwrap();
        assert_eq!(
            chunk
                .heightmap(HeightmapType::WorldSurfaceWg)
                .unwrap()
                .first_available(3, 3)
                .unwrap(),
            11
        );
        chunk.set_block_raw(3, 20, 3, BlockStateId(2)).unwrap();
        // The primed map is a snapshot: the later write is invisible to it.
        assert_eq!(
            chunk
                .heightmap(HeightmapType::WorldSurfaceWg)
                .unwrap()
                .first_available(3, 3)
                .unwrap(),
            11
        );
        chunk.drop_heightmaps(&[HeightmapType::WorldSurfaceWg]);
        assert!(chunk.heightmap(HeightmapType::WorldSurfaceWg).is_none());
        assert!(chunk.heightmap(HeightmapType::MotionBlocking).is_some());
        chunk
            .prime_heightmaps(&[HeightmapType::WorldSurfaceWg])
            .unwrap();
        assert_eq!(
            chunk
                .heightmap(HeightmapType::WorldSurfaceWg)
                .unwrap()
                .first_available(3, 3)
                .unwrap(),
            21
        );
    }

    #[test]
    #[ignore = "benchmark"]
    fn benchmark_fill_noise() {
        use std::time::Instant;
        let registry = test_registry();

        let volume = DensityVolume::new([16, 384, 16], [0, -64, 0], [1, 1, 1]).unwrap();
        let sampler = ConstantSampler(1.0);
        let mut context = SamplerContext::sparse();

        let iters = 50;
        let start = Instant::now();
        for _ in 0..iters {
            let mut chunk =
                TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
            let mut aquifer = DisabledAquifer::new(TestPicker, BlockStateId(0));
            fill_noise(
                &mut chunk,
                volume,
                &sampler,
                &mut context,
                &mut aquifer,
                BlockStateId(2),
            )
            .unwrap();
        }
        let elapsed = start.elapsed();
        println!(
            "benchmark_fill_noise ({} chunks, 384 height): {:?} total, {:.2} ms/chunk",
            iters,
            elapsed,
            elapsed.as_secs_f64() * 1000.0 / iters as f64
        );
    }

    #[test]
    fn release_scratch_inside_fill_noise_callback_does_not_panic() {
        struct ReleasingAquifer {
            released: usize,
        }
        impl TerrainAquifer for ReleasingAquifer {
            fn compute_substance(
                &mut self,
                _: &mut SamplerContext,
                _: [i32; 3],
                _: f64,
            ) -> Result<Option<BlockStateId>, AquiferError> {
                release_scratch();
                self.released += 1;
                Ok(None)
            }
            fn should_schedule_fluid_update(&self) -> bool {
                false
            }
        }

        let registry = test_registry();
        let volume = DensityVolume::new([16, 16, 16], [0, 0, 0], [1, 1, 1]).unwrap();
        let sampler = ConstantSampler(-1.0);
        let mut context = SamplerContext::sparse();
        let mut chunk =
            TerrainChunk::new(ChunkPos::new(0, 0), 0, 16, &registry, Properties).unwrap();
        let mut aquifer = ReleasingAquifer { released: 0 };
        fill_noise(
            &mut chunk,
            volume,
            &sampler,
            &mut context,
            &mut aquifer,
            BlockStateId(2),
        )
        .unwrap();
        assert!(aquifer.released > 0);
        // Once fill_noise finishes, a subsequent release_scratch drops the retained buffers.
        release_scratch();
        let cap_after = SCRATCH_DENSITY.with_borrow(|scratch| {
            scratch.density.capacity() + scratch.gt_bits.capacity() + scratch.le_bits.capacity()
        });
        assert_eq!(cap_after, 0);
    }

    #[test]
    fn terrain_blocks_dead_palette_slot_heightmap_prime_matches_scalar() {
        let registry = test_registry();
        let mut chunk =
            TerrainChunk::new(ChunkPos::new(0, 0), 0, 32, &registry, Properties).unwrap();
        // Populate lower section with stone at y=3 and upper section with a temporary opaque block
        // at (2, 20, 3) plus a non-air water block at (5, 18, 6), then erase the stone at (2, 20, 3)
        // back to air so the upper section keeps a dead (`count == 0`) opaque palette slot.
        chunk.set_block_raw(2, 3, 3, BlockStateId(2)).unwrap();
        chunk.set_block_raw(5, 3, 6, BlockStateId(2)).unwrap();
        chunk.set_block_raw(2, 20, 3, BlockStateId(2)).unwrap();
        chunk.set_block_raw(5, 18, 6, BlockStateId(3)).unwrap();
        chunk.set_block_raw(2, 20, 3, BlockStateId(0)).unwrap();

        // Confirm `section_palette_ids` maps the dead slot to air and every ISA matches block-by-block.
        let mut expected = HeightmapType::ALL.map(|k| Heightmap::new(k, 0, 32).unwrap());
        for map in &mut expected {
            for x in 0..16 {
                for z in 0..16 {
                    for y in (0..32).rev() {
                        let s = chunk.blocks.block_state(x, y, z);
                        if !s.is_air_block() && map.kind().is_opaque(s) {
                            map.update(&chunk.blocks, x, y, z, s).unwrap();
                            break;
                        }
                    }
                }
            }
        }

        for isa in horizon_simd::Isa::supported_list() {
            let mut got = HeightmapType::ALL.map(|k| Heightmap::new(k, 0, 32).unwrap());
            let mut refs: Vec<&mut Heightmap> = got.iter_mut().collect();
            Heightmap::prime_with_isa(&chunk.blocks, &mut refs, isa).unwrap();
            assert_eq!(
                got, expected,
                "TerrainBlocks prime_with_isa mismatch on {isa:?} with dead palette slot"
            );
        }
    }
}
