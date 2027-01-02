//! Packed column heights and the six Java 26.3 heightmap predicates.
//!
//! Block behavior supplies air/fluid facts and resolved block-tag membership.
//! Heightmaps do not infer those facts from collision shapes or block names.
use horizon_core::storage::{PackedStorage, StorageError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum HeightmapType {
    WorldSurfaceWg,
    WorldSurface,
    OceanFloorWg,
    OceanFloor,
    MotionBlocking,
    MotionBlockingNoLeaves,
}

impl HeightmapType {
    pub const ALL: [Self; 6] = [
        Self::WorldSurfaceWg,
        Self::WorldSurface,
        Self::OceanFloorWg,
        Self::OceanFloor,
        Self::MotionBlocking,
        Self::MotionBlockingNoLeaves,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::WorldSurfaceWg => "WORLD_SURFACE_WG",
            Self::WorldSurface => "WORLD_SURFACE",
            Self::OceanFloorWg => "OCEAN_FLOOR_WG",
            Self::OceanFloor => "OCEAN_FLOOR",
            Self::MotionBlocking => "MOTION_BLOCKING",
            Self::MotionBlockingNoLeaves => "MOTION_BLOCKING_NO_LEAVES",
        }
    }

    pub fn send_to_client(self) -> bool {
        matches!(
            self,
            Self::WorldSurface | Self::MotionBlocking | Self::MotionBlockingNoLeaves
        )
    }

    pub fn keep_after_worldgen(self) -> bool {
        !matches!(self, Self::WorldSurfaceWg | Self::OceanFloorWg)
    }

    pub fn is_opaque(self, state: impl HeightmapState) -> bool {
        match self {
            Self::WorldSurfaceWg | Self::WorldSurface => !state.is_air(),
            Self::OceanFloorWg | Self::OceanFloor => state.blocks_motion_in_heightmap(),
            Self::MotionBlocking => state.blocks_motion_in_heightmap() || state.has_fluid(),
            Self::MotionBlockingNoLeaves => {
                state.blocks_motion_in_heightmap_no_leaves() || state.has_fluid()
            }
        }
    }
}

pub trait HeightmapState: Copy {
    fn is_air(self) -> bool;
    /// Exact AIR block identity, distinct from cave/void air.
    fn is_air_block(self) -> bool;
    fn has_fluid(self) -> bool;
    fn blocks_motion_in_heightmap(self) -> bool;
    fn blocks_motion_in_heightmap_no_leaves(self) -> bool;
}

/// Packed or unpacked 4,096-cell palette indices for a single 16×16×16 section
/// in `(y << 8) | (z << 4) | x` order (`y, z, x in 0..16`).
#[derive(Clone, Copy, Debug)]
pub enum SectionIds<'a> {
    /// Padded per-`u64` packed indices (`bits` in `1..=16`, low bits first,
    /// matching [`PackedStorage`]).
    Packed { bits: u8, words: &'a [u64] },
    /// Already unpacked 4,096 palette IDs in `(y << 8) | (z << 4) | x` order.
    Unpacked(&'a [u16; 4096]),
}

pub trait HeightmapChunk {
    type State: HeightmapState;
    fn min_y(&self) -> i32;
    fn height(&self) -> i32;
    fn highest_section_y(&self) -> i32;
    fn block_state(&self, x: i32, y: i32, z: i32) -> Self::State;
    /// When the 16-block section starting at `section_y` holds one state in
    /// every cell, returns that state so heightmap scans can resolve or skip
    /// the whole section in a single check.
    fn uniform_section(&self, _section_y: i32) -> Option<Self::State> {
        None
    }
    /// Optionally fills `palette` with this section's states and returns its
    /// 4,096 palette indices in `(y << 8) | (z << 4) | x` order so
    /// [`Heightmap::prime`] can classify each palette entry once and scan
    /// contiguous 256-entry Y-planes in bulk.
    fn section_palette_ids<'a>(
        &'a self,
        _section_y: i32,
        _palette: &mut Vec<Self::State>,
    ) -> Option<SectionIds<'a>> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeightmapError {
    InvalidBounds,
    MismatchedChunk,
    Storage(StorageError),
}
impl From<StorageError> for HeightmapError {
    fn from(value: StorageError) -> Self {
        Self::Storage(value)
    }
}
impl std::fmt::Display for HeightmapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for HeightmapError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heightmap {
    kind: HeightmapType,
    min_y: i32,
    height: i32,
    data: PackedStorage,
}

impl Heightmap {
    /// The heap bytes of its packed heights.
    pub fn heap_bytes(&self) -> usize {
        self.data.heap_bytes()
    }
    /// Bounded to the vanilla codec's positive, aligned vertical ranges.
    pub fn new(kind: HeightmapType, min_y: i32, height: i32) -> Result<Self, HeightmapError> {
        if !(-2032..=2031).contains(&min_y)
            || !(16..=4064).contains(&height)
            || min_y % 16 != 0
            || height % 16 != 0
            || min_y + height > 2032
        {
            return Err(HeightmapError::InvalidBounds);
        }
        let bits = (32 - (height as u32).leading_zeros()) as u8;
        Ok(Self {
            kind,
            min_y,
            height,
            data: PackedStorage::new(bits, 256)?,
        })
    }

    /// A map of known heights above `min_y`, by Z, then X. None may be above the level.
    pub(crate) fn from_heights(
        kind: HeightmapType,
        min_y: i32,
        height: i32,
        heights: &[u32; 256],
    ) -> Result<Self, HeightmapError> {
        let mut map = Self::new(kind, min_y, height)?;
        if heights.iter().any(|&above| above > height as u32) {
            return Err(HeightmapError::InvalidBounds);
        }
        map.data = PackedStorage::pack_from(map.data.bits(), heights)?;
        Ok(map)
    }

    pub fn kind(&self) -> HeightmapType {
        self.kind
    }
    pub fn raw_data(&self) -> &[u64] {
        self.data.words()
    }

    fn index(x: i32, z: i32) -> usize {
        x.wrapping_add(z.wrapping_mul(16)) as usize
    }

    /// Whether `update` at (`x`, `y`, `z`) returns at once, whatever the
    /// state: the block is two or more below the first available one. `x`
    /// and `z` are within 0..16. Most generation writes are (the surface
    /// rule turns every stone under y 8 to deepslate), and this skips the
    /// checks `update` does first.
    #[inline]
    pub fn below_update(&self, chunk: &impl HeightmapChunk, x: i32, y: i32, z: i32) -> bool {
        debug_assert!((0..16).contains(&x) && (0..16).contains(&z));
        let first = (self.data.read(Self::index(x, z)) as i32).wrapping_add(self.min_y);
        y <= first.wrapping_sub(2) && self.check_chunk(chunk).is_ok()
    }

    pub fn first_available(&self, x: i32, z: i32) -> Result<i32, HeightmapError> {
        Ok((self.data.get(Self::index(x, z))? as i32).wrapping_add(self.min_y))
    }

    /// Whether any column of the local square `x0..=x1` by `z0..=z1` (each
    /// within 0..16) has its first available y at or above `y`.
    pub fn any_first_available_at_least(
        &self,
        [x0, x1]: [i32; 2],
        [z0, z1]: [i32; 2],
        y: i32,
    ) -> bool {
        debug_assert!(0 <= x0 && x1 < 16 && 0 <= z0 && z1 < 16);
        (z0..=z1).any(|z| {
            (x0..=x1)
                .any(|x| (self.data.read(Self::index(x, z)) as i32).wrapping_add(self.min_y) >= y)
        })
    }

    pub fn highest_taken(&self, x: i32, z: i32) -> Result<i32, HeightmapError> {
        Ok(self.first_available(x, z)?.wrapping_sub(1))
    }

    fn set_height(&mut self, x: i32, z: i32, y: i32) -> Result<(), HeightmapError> {
        self.data
            .set(Self::index(x, z), y.wrapping_sub(self.min_y) as u32)?;
        Ok(())
    }

    fn check_chunk(&self, chunk: &impl HeightmapChunk) -> Result<(), HeightmapError> {
        if chunk.min_y() != self.min_y || chunk.height() != self.height {
            return Err(HeightmapError::MismatchedChunk);
        }
        Ok(())
    }

    /// The caller writes the new state to the chunk before updating its maps.
    pub fn update<C: HeightmapChunk>(
        &mut self,
        chunk: &C,
        x: i32,
        y: i32,
        z: i32,
        state: C::State,
    ) -> Result<bool, HeightmapError> {
        self.check_chunk(chunk)?;
        let first = self.first_available(x, z)?;
        if y <= first.wrapping_sub(2) {
            return Ok(false);
        }
        if self.kind.is_opaque(state) {
            if y >= first {
                self.set_height(x, z, y.wrapping_add(1))?;
                return Ok(true);
            }
        } else if y == first.wrapping_sub(1) {
            let mut scan_y = y.wrapping_sub(1);
            while scan_y >= self.min_y {
                if (scan_y.wrapping_sub(self.min_y) & 15) == 15 {
                    let section_y = scan_y.wrapping_sub(15);
                    if let Some(uniform) = chunk.uniform_section(section_y) {
                        if self.kind.is_opaque(uniform) {
                            self.set_height(x, z, scan_y.wrapping_add(1))?;
                            return Ok(true);
                        }
                        scan_y = section_y.wrapping_sub(1);
                        continue;
                    }
                }
                if self.kind.is_opaque(chunk.block_state(x, scan_y, z)) {
                    self.set_height(x, z, scan_y.wrapping_add(1))?;
                    return Ok(true);
                }
                scan_y -= 1;
            }
            self.set_height(x, z, self.min_y)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Matching lengths preserve all bits, including padding and unused slots.
    /// A length mismatch primes this registered map from the chunk instead.
    pub fn set_raw_data(
        &mut self,
        chunk: &impl HeightmapChunk,
        words: &[u64],
    ) -> Result<(), HeightmapError> {
        self.check_chunk(chunk)?;
        if words.len() == self.data.words().len() {
            self.data = PackedStorage::from_words(self.data.bits(), 256, words.to_vec())?;
            Ok(())
        } else {
            Self::prime(chunk, &mut [self])
        }
    }

    /// Preserves caller map order and scans X, then Z, then descending Y.
    /// An unfound column retains its previous value, including during re-priming.
    pub fn prime(
        chunk: &impl HeightmapChunk,
        maps: &mut [&mut Self],
    ) -> Result<(), HeightmapError> {
        Self::prime_with_isa(chunk, maps, horizon_simd::Isa::detect())
    }

    /// Same as [`Self::prime`], selecting `isa` explicitly for SIMD plane unpacking
    /// and hit scanning (used by cross-ISA parity tests and benchmarks).
    pub fn prime_with_isa(
        chunk: &impl HeightmapChunk,
        maps: &mut [&mut Self],
        isa: horizon_simd::Isa,
    ) -> Result<(), HeightmapError> {
        if maps.is_empty() {
            return Ok(());
        }
        for map in maps.iter() {
            map.check_chunk(chunk)?;
        }
        let min_y = chunk.min_y();
        let upper = chunk.highest_section_y().wrapping_add(16);
        let aligned_sections = upper >= min_y
            && upper <= min_y.saturating_add(chunk.height())
            && (upper.wrapping_sub(min_y) & 15) == 0;
        if aligned_sections && maps.len() <= 7 {
            let section_count = ((upper - min_y) >> 4) as usize;
            if section_count == 0 {
                return Ok(());
            }
            let top_sy = min_y + ((section_count - 1) as i32) * 16;
            let top_uniform = chunk.uniform_section(top_sy);
            let mut palette = Vec::new();
            let top_bulk = if top_uniform.is_none() {
                chunk.section_palette_ids(top_sy, &mut palette)
            } else {
                None
            };
            if top_uniform.is_some() || top_bulk.is_some() {
                Self::prime_sections_bulk(
                    chunk,
                    maps,
                    min_y,
                    section_count,
                    top_uniform,
                    top_bulk,
                    &mut palette,
                    isa,
                );
                return Ok(());
            }
        }
        if maps.len() <= 64 && aligned_sections {
            let full_mask = if maps.len() == 64 {
                u64::MAX
            } else {
                (1u64 << maps.len()) - 1
            };
            let section_count = ((upper - min_y) >> 4) as usize;
            // Cache per-section uniformity once across all 256 columns.
            let mut uniforms = Vec::with_capacity(section_count);
            for s in 0..section_count {
                let sy = min_y + (s as i32) * 16;
                uniforms.push(chunk.uniform_section(sy));
            }
            for x in 0..16 {
                for z in 0..16 {
                    let col = Self::index(x, z);
                    let mut remaining = full_mask;
                    for s in (0..section_count).rev() {
                        let section_y = min_y + (s as i32) * 16;
                        if let Some(state) = uniforms[s] {
                            if !state.is_air_block() {
                                let top_height = section_y.wrapping_add(16);
                                let mut bits = remaining;
                                while bits != 0 {
                                    let idx = bits.trailing_zeros() as usize;
                                    bits &= bits - 1;
                                    if maps[idx].kind.is_opaque(state) {
                                        maps[idx].set_height(x, z, top_height)?;
                                        remaining &= !(1u64 << idx);
                                    }
                                }
                                if remaining == 0 {
                                    break;
                                }
                            }
                            continue;
                        }
                        let mut y = section_y.wrapping_add(15);
                        while y >= section_y {
                            let state = chunk.block_state(x, y, z);
                            if !state.is_air_block() {
                                let height = y.wrapping_add(1);
                                let mut bits = remaining;
                                while bits != 0 {
                                    let idx = bits.trailing_zeros() as usize;
                                    bits &= bits - 1;
                                    if maps[idx].kind.is_opaque(state) {
                                        maps[idx]
                                            .data
                                            .write(col, height.wrapping_sub(min_y) as u32);
                                        remaining &= !(1u64 << idx);
                                    }
                                }
                                if remaining == 0 {
                                    break;
                                }
                            }
                            y -= 1;
                        }
                        if remaining == 0 {
                            break;
                        }
                    }
                }
            }
            return Ok(());
        }
        let mut remaining = Vec::with_capacity(maps.len());
        for x in 0..16 {
            for z in 0..16 {
                remaining.clear();
                remaining.extend(0..maps.len());
                let mut y = upper.wrapping_sub(1);
                while y >= min_y {
                    let state = chunk.block_state(x, y, z);
                    if !state.is_air_block() {
                        let mut i = 0;
                        while i < remaining.len() {
                            let map = &mut maps[remaining[i]];
                            if map.kind.is_opaque(state) {
                                map.set_height(x, z, y.wrapping_add(1))?;
                                remaining.remove(i);
                            } else {
                                i += 1;
                            }
                        }
                        if remaining.is_empty() {
                            break;
                        }
                    }
                    y -= 1;
                }
            }
        }
        Ok(())
    }

    /// Bulk section-plane heightmap primer for `1..=7` maps.
    ///
    /// Classifies each section's palette once into a per-palette-id `u8` opacity
    /// bitmask (bit `m` = `!is_air_block && is_opaque(maps[m])`; exact air blocks map
    /// to `0`), skips whole sections with zero active opacity bits, and scans contiguous
    /// 256-entry Y-planes (`y = 15..0`) updating `[u16; 256]` heights until all columns resolve.
    #[allow(clippy::too_many_arguments)]
    fn prime_sections_bulk<C: HeightmapChunk>(
        chunk: &C,
        maps: &mut [&mut Self],
        min_y: i32,
        section_count: usize,
        mut first_uniform: Option<C::State>,
        mut first_bulk: Option<SectionIds<'_>>,
        palette: &mut Vec<C::State>,
        isa: horizon_simd::Isa,
    ) {
        const UNSET: u16 = u16::MAX;
        let map_count = maps.len();
        debug_assert!((1..=7).contains(&map_count));
        let full_mask = ((1u16 << map_count) - 1) as u8;
        let mut rem = [full_mask; 256];
        let mut remaining_per_map = [0u16; 7];
        for slot in &mut remaining_per_map[..map_count] {
            *slot = 256;
        }
        let mut active_maps = full_mask;
        let mut heights = [[UNSET; 256]; 7];
        let mut palette_masks = Vec::new();
        let mut ids_buf: Vec<u16> = Vec::new();

        for s in (0..section_count).rev() {
            if active_maps == 0 {
                break;
            }
            let section_y = min_y + (s as i32) * 16;
            let section_base_rel = (s * 16) as u16;
            let is_top = s == section_count - 1;

            let uniform = if is_top {
                first_uniform.take()
            } else {
                chunk.uniform_section(section_y)
            };
            if let Some(state) = uniform {
                if !state.is_air_block() {
                    let mut state_mask = 0u8;
                    for (m, map) in maps.iter().enumerate() {
                        if (active_maps & (1u8 << m)) != 0 && map.kind.is_opaque(state) {
                            state_mask |= 1u8 << m;
                        }
                    }
                    if state_mask != 0 {
                        let top_rel = section_base_rel + 16;
                        for (col, r_slot) in rem.iter_mut().enumerate() {
                            let mut h = *r_slot & state_mask;
                            if h != 0 {
                                *r_slot &= !h;
                                while h != 0 {
                                    let m = h.trailing_zeros() as usize;
                                    h &= h - 1;
                                    heights[m][col] = top_rel;
                                    remaining_per_map[m] -= 1;
                                }
                            }
                        }
                        active_maps = recompute_active_maps(&remaining_per_map, map_count);
                    }
                }
                continue;
            }

            let bulk = if is_top {
                first_bulk.take()
            } else {
                chunk.section_palette_ids(section_y, palette)
            };
            if let Some(section_ids) = bulk {
                palette_masks.clear();
                palette_masks.reserve(palette.len());
                let mut section_union = 0u8;
                for &state in palette.iter() {
                    let mut mask = 0u8;
                    if !state.is_air_block() {
                        for (m, map) in maps.iter().enumerate() {
                            if (active_maps & (1u8 << m)) != 0 && map.kind.is_opaque(state) {
                                mask |= 1u8 << m;
                            }
                        }
                    }
                    section_union |= mask;
                    palette_masks.push(mask);
                }
                if section_union == 0 {
                    continue;
                }

                match section_ids {
                    SectionIds::Packed { bits: 4, words } if words.len() >= 256 => {
                        let mut lut = [0u8; 16];
                        for (dst, &src) in lut.iter_mut().zip(palette_masks.iter()) {
                            *dst = src;
                        }
                        let section_words: &[u64; 256] = words[..256].try_into().unwrap();
                        horizon_simd::unpack::scan_u4_section_heights_with_isa(
                            section_words,
                            &lut,
                            section_base_rel + 1,
                            map_count,
                            &mut rem,
                            &mut heights,
                            &mut remaining_per_map,
                            isa,
                        );
                        active_maps = recompute_active_maps(&remaining_per_map, map_count);
                        continue;
                    }
                    SectionIds::Packed { bits, words }
                        if (1..=16).contains(&bits)
                            && words.len() >= 4096usize.div_ceil(64 / usize::from(bits)) =>
                    {
                        if ids_buf.len() < 4096 {
                            ids_buf.resize(4096, 0);
                        }
                        let ids: &mut [u16; 4096] = (&mut ids_buf[..4096]).try_into().unwrap();
                        unpack_packed_u16(bits, words, ids, isa);
                        for y in (0..16usize).rev() {
                            let rel_height = section_base_rel + y as u16 + 1;
                            if scan_plane_u16_ids(
                                &ids[y * 256..(y + 1) * 256],
                                &palette_masks,
                                rel_height,
                                &mut rem,
                                &mut heights,
                                &mut remaining_per_map,
                                map_count,
                                &mut active_maps,
                            ) {
                                break;
                            }
                        }
                        continue;
                    }
                    SectionIds::Unpacked(ids) => {
                        for y in (0..16usize).rev() {
                            let rel_height = section_base_rel + y as u16 + 1;
                            if scan_plane_u16_ids(
                                &ids[y * 256..(y + 1) * 256],
                                &palette_masks,
                                rel_height,
                                &mut rem,
                                &mut heights,
                                &mut remaining_per_map,
                                map_count,
                                &mut active_maps,
                            ) {
                                break;
                            }
                        }
                        continue;
                    }
                    SectionIds::Packed { .. } => {}
                }
            }

            // Fallback for a non-uniform section without bulk palette IDs: scan only unresolved
            // columns plane-by-plane.
            for y in (0..16usize).rev() {
                let world_y = section_y + y as i32;
                let rel_height = section_base_rel + y as u16 + 1;
                let mut any_resolved = false;
                for (col, r_slot) in rem.iter_mut().enumerate() {
                    let r = *r_slot;
                    if r == 0 {
                        continue;
                    }
                    let state = chunk.block_state((col & 15) as i32, world_y, (col >> 4) as i32);
                    if !state.is_air_block() {
                        let mut bits = r;
                        let mut cleared = 0u8;
                        while bits != 0 {
                            let m = bits.trailing_zeros() as usize;
                            bits &= bits - 1;
                            if maps[m].kind.is_opaque(state) {
                                heights[m][col] = rel_height;
                                remaining_per_map[m] -= 1;
                                cleared |= 1u8 << m;
                                any_resolved = true;
                            }
                        }
                        *r_slot = r & !cleared;
                    }
                }
                if any_resolved {
                    active_maps = recompute_active_maps(&remaining_per_map, map_count);
                    if active_maps == 0 {
                        break;
                    }
                }
            }
        }

        // Flush resolved heights into each packed heightmap, preserving unresolved columns.
        for (m, map) in maps.iter_mut().enumerate() {
            let col_heights = &heights[m];
            if remaining_per_map[m] == 0 {
                for (col, &h) in col_heights.iter().enumerate() {
                    map.data.write(col, u32::from(h));
                }
            } else {
                for (col, &h) in col_heights.iter().enumerate() {
                    if h != UNSET {
                        map.data.write(col, u32::from(h));
                    }
                }
            }
        }
    }
}

#[inline(always)]
fn recompute_active_maps(remaining_per_map: &[u16; 7], map_count: usize) -> u8 {
    let mut active = 0u8;
    for (m, &left) in remaining_per_map[..map_count].iter().enumerate() {
        if left > 0 {
            active |= 1u8 << m;
        }
    }
    active
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn scan_plane_u16_ids(
    plane_ids: &[u16],
    palette_masks: &[u8],
    rel_height: u16,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
    map_count: usize,
    active_maps: &mut u8,
) -> bool {
    let mut any_resolved = false;
    for (col, r_slot) in rem.iter_mut().enumerate() {
        let r = *r_slot;
        if r == 0 {
            continue;
        }
        let mask = palette_masks
            .get(plane_ids[col] as usize)
            .copied()
            .unwrap_or(0);
        let mut h = mask & r;
        if h != 0 {
            *r_slot = r & !h;
            while h != 0 {
                let m = h.trailing_zeros() as usize;
                h &= h - 1;
                heights[m][col] = rel_height;
                remaining_per_map[m] -= 1;
            }
            any_resolved = true;
        }
    }
    if any_resolved {
        *active_maps = recompute_active_maps(remaining_per_map, map_count);
    }
    *active_maps == 0
}

#[inline(always)]
fn unpack_fixed_u16<const BITS: u32, const PER_WORD: usize>(words: &[u64], out: &mut [u16; 4096]) {
    let mask = (1u64 << BITS) - 1;
    let (chunks, tail) = out.as_chunks_mut::<PER_WORD>();
    for (&word, chunk) in words.iter().zip(chunks.iter_mut()) {
        let mut w = word;
        for dst in chunk {
            *dst = (w & mask) as u16;
            w >>= BITS;
        }
    }
    if !tail.is_empty() {
        let mut w = words[chunks.len()];
        for dst in tail {
            *dst = (w & mask) as u16;
            w >>= BITS;
        }
    }
}

fn unpack_packed_u16(bits: u8, words: &[u64], out: &mut [u16; 4096], isa: horizon_simd::Isa) {
    match bits {
        1 => unpack_fixed_u16::<1, 64>(words, out),
        2 => unpack_fixed_u16::<2, 32>(words, out),
        3 => unpack_fixed_u16::<3, 21>(words, out),
        4 => horizon_simd::unpack::unpack_u4_to_u16_with_isa(words, out, isa),
        5 => unpack_fixed_u16::<5, 12>(words, out),
        6 => unpack_fixed_u16::<6, 10>(words, out),
        7 => unpack_fixed_u16::<7, 9>(words, out),
        8 => horizon_simd::unpack::unpack_u8_to_u16_with_isa(words, out, isa),
        9 => unpack_fixed_u16::<9, 7>(words, out),
        10 => unpack_fixed_u16::<10, 6>(words, out),
        11 => unpack_fixed_u16::<11, 5>(words, out),
        12 => unpack_fixed_u16::<12, 5>(words, out),
        15 => unpack_fixed_u16::<15, 4>(words, out),
        16 => unpack_fixed_u16::<16, 4>(words, out),
        bits => {
            let per_word = 64 / usize::from(bits);
            let mask = (1u64 << bits) - 1;
            let shift = u32::from(bits);
            let full_words = out.len() / per_word;
            let (full, tail) = out.split_at_mut(full_words * per_word);
            for (&word, chunk) in words[..full_words]
                .iter()
                .zip(full.chunks_exact_mut(per_word))
            {
                let mut w = word;
                for dst in chunk {
                    *dst = (w & mask) as u16;
                    w >>= shift;
                }
            }
            if !tail.is_empty() {
                let mut w = words[full_words];
                for dst in tail {
                    *dst = (w & mask) as u16;
                    w >>= shift;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_known_height_above_the_level_is_refused() {
        let of = |top| {
            let mut heights = [70; 256];
            heights[37] = top;
            Heightmap::from_heights(HeightmapType::WorldSurface, -64, 384, &heights)
        };
        assert!(of(384).is_ok());
        // The second would come back as 0 from the 9 bits a height has.
        for top in [385, 512] {
            assert_eq!(of(top), Err(HeightmapError::InvalidBounds), "{top}");
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Cell {
        Air,
        Leaves,
        Water,
        Stone,
    }

    impl HeightmapState for Cell {
        fn is_air(self) -> bool {
            matches!(self, Self::Air)
        }
        fn is_air_block(self) -> bool {
            matches!(self, Self::Air)
        }
        fn has_fluid(self) -> bool {
            matches!(self, Self::Water)
        }
        fn blocks_motion_in_heightmap(self) -> bool {
            matches!(self, Self::Leaves | Self::Stone)
        }
        fn blocks_motion_in_heightmap_no_leaves(self) -> bool {
            matches!(self, Self::Stone)
        }
    }

    struct MockChunk {
        min_y: i32,
        sections: Vec<Option<Box<[Cell; 4096]>>>,
        uniform: Vec<Option<Cell>>,
        report_uniform: bool,
    }

    impl MockChunk {
        fn new(min_y: i32, section_count: usize, report_uniform: bool) -> Self {
            Self {
                min_y,
                sections: vec![None; section_count],
                uniform: vec![Some(Cell::Air); section_count],
                report_uniform,
            }
        }
        fn fill_section(&mut self, s: usize, cell: Cell) {
            self.sections[s] = None;
            self.uniform[s] = Some(cell);
        }
        fn set(&mut self, x: i32, y: i32, z: i32, cell: Cell) {
            let s = ((y - self.min_y) >> 4) as usize;
            let fill = self.uniform[s].unwrap_or(Cell::Air);
            let data = self.sections[s].get_or_insert_with(|| Box::new([fill; 4096]));
            let idx = (((y - self.min_y) & 15) as usize) << 8 | ((z as usize) << 4) | (x as usize);
            data[idx] = cell;
            self.uniform[s] = None;
        }
    }

    impl HeightmapChunk for MockChunk {
        type State = Cell;
        fn min_y(&self) -> i32 {
            self.min_y
        }
        fn height(&self) -> i32 {
            self.sections.len() as i32 * 16
        }
        fn highest_section_y(&self) -> i32 {
            let top = self
                .sections
                .iter()
                .zip(&self.uniform)
                .rposition(|(data, u)| data.is_some() || *u != Some(Cell::Air))
                .unwrap_or(0);
            self.min_y + top as i32 * 16
        }
        fn block_state(&self, x: i32, y: i32, z: i32) -> Cell {
            let s = ((y - self.min_y) >> 4) as usize;
            if let Some(data) = &self.sections[s] {
                let idx =
                    (((y - self.min_y) & 15) as usize) << 8 | ((z as usize) << 4) | (x as usize);
                data[idx]
            } else {
                self.uniform[s].unwrap_or(Cell::Air)
            }
        }
        fn uniform_section(&self, section_y: i32) -> Option<Cell> {
            if !self.report_uniform {
                return None;
            }
            let s = ((section_y - self.min_y) >> 4) as usize;
            self.uniform[s]
        }
    }

    fn baseline_prime(
        chunk: &impl HeightmapChunk,
        maps: &mut [&mut Heightmap],
    ) -> Result<(), HeightmapError> {
        if maps.is_empty() {
            return Ok(());
        }
        for map in maps.iter() {
            map.check_chunk(chunk)?;
        }
        let upper = chunk.highest_section_y().wrapping_add(16);
        let mut remaining = Vec::with_capacity(maps.len());
        for x in 0..16 {
            for z in 0..16 {
                remaining.clear();
                remaining.extend(0..maps.len());
                let mut y = upper.wrapping_sub(1);
                while y >= chunk.min_y() {
                    let state = chunk.block_state(x, y, z);
                    if !state.is_air_block() {
                        let mut i = 0;
                        while i < remaining.len() {
                            let map = &mut maps[remaining[i]];
                            if map.kind.is_opaque(state) {
                                map.set_height(x, z, y.wrapping_add(1))?;
                                remaining.remove(i);
                            } else {
                                i += 1;
                            }
                        }
                        if remaining.is_empty() {
                            break;
                        }
                    }
                    y -= 1;
                }
            }
        }
        Ok(())
    }

    fn realistic_chunk(report_uniform: bool) -> MockChunk {
        // Overworld -64..320 (24 sections): solid deepslate/stone below, ocean/air gap,
        // sparse leaves/water canopy high up (forcing highest_section_y = 144).
        let mut c = MockChunk::new(-64, 24, report_uniform);
        for s in 0..6 {
            c.fill_section(s, Cell::Stone);
        }
        // Section 6 (y=32..47): ocean water
        c.fill_section(6, Cell::Water);
        // Sections 7..12 (y=48..143): air
        // Section 13 (y=144..159): a few high canopy leaves at sparse columns
        for x in (0..16).step_by(4) {
            for z in (0..16).step_by(4) {
                c.set(x, 150, z, Cell::Leaves);
            }
        }
        c
    }

    #[test]
    fn prime_and_update_with_uniform_sections_match_baseline() {
        let fast_chunk = realistic_chunk(true);
        let base_chunk = realistic_chunk(false);
        let kinds = [
            HeightmapType::WorldSurface,
            HeightmapType::OceanFloor,
            HeightmapType::MotionBlocking,
            HeightmapType::MotionBlockingNoLeaves,
        ];
        let mut base_maps: Vec<_> = kinds
            .iter()
            .map(|&k| Heightmap::new(k, -64, 384).unwrap())
            .collect();
        let mut fast_maps: Vec<_> = kinds
            .iter()
            .map(|&k| Heightmap::new(k, -64, 384).unwrap())
            .collect();

        let mut base_refs: Vec<&mut Heightmap> = base_maps.iter_mut().collect();
        let mut fast_refs: Vec<&mut Heightmap> = fast_maps.iter_mut().collect();
        baseline_prime(&base_chunk, &mut base_refs).unwrap();
        Heightmap::prime(&fast_chunk, &mut fast_refs).unwrap();
        assert_eq!(fast_maps, base_maps);

        // Removing a high canopy leaf scans down across 6 uniform air sections to water/stone.
        let mut fast_edited = realistic_chunk(true);
        let mut base_edited = realistic_chunk(false);
        fast_edited.set(0, 150, 0, Cell::Air);
        base_edited.set(0, 150, 0, Cell::Air);
        for (fast_map, base_map) in fast_maps.iter_mut().zip(base_maps.iter_mut()) {
            assert_eq!(
                fast_map.update(&fast_edited, 0, 150, 0, Cell::Air).unwrap(),
                base_map.update(&base_edited, 0, 150, 0, Cell::Air).unwrap(),
            );
            assert_eq!(fast_map, base_map);
        }
    }

    #[test]
    #[ignore = "microbenchmark: cargo test --release -p horizon-world --lib heightmap::tests::benchmark_heightmap_prime -- --ignored --nocapture"]
    fn benchmark_heightmap_prime() {
        use std::{hint::black_box, time::Instant};

        const ROUNDS: u32 = 31;
        const ITERS: usize = 500;
        let chunk = realistic_chunk(true);
        let kinds = [
            HeightmapType::WorldSurface,
            HeightmapType::OceanFloor,
            HeightmapType::MotionBlocking,
            HeightmapType::MotionBlockingNoLeaves,
        ];
        let mut times = [Vec::new(), Vec::new()];
        for round in 0..ROUNDS {
            for optimized in [round % 2 == 0, round % 2 != 0] {
                let mut maps: Vec<_> = kinds
                    .iter()
                    .map(|&k| Heightmap::new(k, -64, 384).unwrap())
                    .collect();
                let mut refs: Vec<&mut Heightmap> = maps.iter_mut().collect();
                let started = Instant::now();
                for _ in 0..ITERS {
                    if optimized {
                        Heightmap::prime(black_box(&chunk), &mut refs).unwrap();
                    } else {
                        baseline_prime(black_box(&chunk), &mut refs).unwrap();
                    }
                    black_box(refs[0].raw_data()[0]);
                }
                if round > 0 {
                    times[usize::from(optimized)]
                        .push(started.elapsed().as_secs_f64() * 1e6 / ITERS as f64);
                }
            }
        }
        for v in &mut times {
            v.sort_by(f64::total_cmp);
        }
        let median = |v: &[f64]| v[v.len() / 2];
        println!(
            "Heightmap::prime (4 maps, Overworld): baseline {:7.3} us/op  optimized {:7.3} us/op  speedup {:6.2}x",
            median(&times[0]),
            median(&times[1]),
            median(&times[0]) / median(&times[1])
        );
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum RichCell {
        Air,
        CaveAir,
        Flower,
        Water,
        Leaves,
        Stone,
    }

    impl HeightmapState for RichCell {
        fn is_air(self) -> bool {
            matches!(self, Self::Air | Self::CaveAir)
        }
        fn is_air_block(self) -> bool {
            matches!(self, Self::Air)
        }
        fn has_fluid(self) -> bool {
            matches!(self, Self::Water)
        }
        fn blocks_motion_in_heightmap(self) -> bool {
            matches!(self, Self::Leaves | Self::Stone)
        }
        fn blocks_motion_in_heightmap_no_leaves(self) -> bool {
            matches!(self, Self::Stone)
        }
    }

    enum RichSection {
        Uniform(RichCell),
        Packed {
            palette: Vec<RichCell>,
            storage: PackedStorage,
        },
        Unpacked {
            palette: Vec<RichCell>,
            ids: Box<[u16; 4096]>,
        },
    }

    struct RichMockChunk {
        min_y: i32,
        sections: Vec<RichSection>,
        enable_bulk: bool,
    }

    impl RichMockChunk {
        fn build_packed(bits: u8, palette: Vec<RichCell>, ids: &[u16; 4096]) -> RichSection {
            let mut storage = PackedStorage::new(bits, 4096).unwrap();
            for (i, &id) in ids.iter().enumerate() {
                storage.write(i, u32::from(id));
            }
            RichSection::Packed { palette, storage }
        }
    }

    impl HeightmapChunk for RichMockChunk {
        type State = RichCell;
        fn min_y(&self) -> i32 {
            self.min_y
        }
        fn height(&self) -> i32 {
            self.sections.len() as i32 * 16
        }
        fn highest_section_y(&self) -> i32 {
            let top = self
                .sections
                .iter()
                .rposition(|s| !matches!(s, RichSection::Uniform(RichCell::Air)))
                .unwrap_or(0);
            self.min_y + top as i32 * 16
        }
        fn block_state(&self, x: i32, y: i32, z: i32) -> RichCell {
            let s = ((y - self.min_y) >> 4) as usize;
            let idx = (((y - self.min_y) & 15) as usize) << 8 | ((z as usize) << 4) | (x as usize);
            match &self.sections[s] {
                RichSection::Uniform(c) => *c,
                RichSection::Packed { palette, storage } => palette[storage.read(idx) as usize],
                RichSection::Unpacked { palette, ids } => palette[ids[idx] as usize],
            }
        }
        fn uniform_section(&self, section_y: i32) -> Option<RichCell> {
            if !self.enable_bulk {
                return None;
            }
            let s = ((section_y - self.min_y) >> 4) as usize;
            match &self.sections[s] {
                RichSection::Uniform(c) => Some(*c),
                _ => None,
            }
        }
        fn section_palette_ids<'a>(
            &'a self,
            section_y: i32,
            palette_out: &mut Vec<RichCell>,
        ) -> Option<SectionIds<'a>> {
            if !self.enable_bulk {
                return None;
            }
            let s = ((section_y - self.min_y) >> 4) as usize;
            match &self.sections[s] {
                RichSection::Uniform(_) => None,
                RichSection::Packed { palette, storage } => {
                    palette_out.clear();
                    palette_out.extend_from_slice(palette);
                    Some(SectionIds::Packed {
                        bits: storage.bits(),
                        words: storage.words(),
                    })
                }
                RichSection::Unpacked { palette, ids } => {
                    palette_out.clear();
                    palette_out.extend_from_slice(palette);
                    Some(SectionIds::Unpacked(ids))
                }
            }
        }
    }

    #[test]
    fn prime_bulk_all_isas_and_all_six_types_match_baseline() {
        let base_palette = vec![
            RichCell::Air,
            RichCell::CaveAir,
            RichCell::Flower,
            RichCell::Water,
            RichCell::Leaves,
            RichCell::Stone,
        ];
        // Build distinct 4-bit, 5-bit, 8-bit, and unpacked sections covering:
        // - sparse single-column hits, dense terrain, cave-air-only (section skip), partial columns
        let mut sparse_ids = [0u16; 4096];
        for col in [0usize, 15, 16, 31, 63, 64, 127, 128, 191, 254, 255] {
            sparse_ids[(12 << 8) | col] = 4; // Leaves
            sparse_ids[(7 << 8) | col] = 2; // Flower
            sparse_ids[(3 << 8) | col] = 3; // Water
        }

        let mut cave_air_ids = [0u16; 4096];
        for (i, slot) in cave_air_ids.iter_mut().enumerate() {
            *slot = if i % 3 == 0 { 1 } else { 0 }; // Air + CaveAir only (no map considers either opaque)
        }

        let mut dense_5bit_palette = base_palette.clone();
        while dense_5bit_palette.len() < 20 {
            dense_5bit_palette.push(base_palette[dense_5bit_palette.len() % base_palette.len()]);
        }
        let mut dense_5bit_ids = [0u16; 4096];
        for y in 0..16usize {
            for col in 0..256usize {
                let idx = (y << 8) | col;
                dense_5bit_ids[idx] = if y < 4 && col % 7 != 0 {
                    5 // Stone
                } else if y < 9 && col % 3 == 0 {
                    3 // Water
                } else if y == 14 && col % 5 == 0 {
                    18 // extra palette entry (Air)
                } else if y == 11 && col % 4 == 0 {
                    16 // extra palette entry (Leaves)
                } else {
                    0
                };
            }
        }

        let mut dense_8bit_palette = base_palette.clone();
        while dense_8bit_palette.len() < 160 {
            dense_8bit_palette.push(base_palette[dense_8bit_palette.len() % base_palette.len()]);
        }
        let mut dense_8bit_ids = [0u16; 4096];
        for y in 0..16usize {
            for col in 0..256usize {
                let idx = (y << 8) | col;
                dense_8bit_ids[idx] = if y == 10 && col % 2 == 0 {
                    ((col * 17 + y) % 160) as u16
                } else {
                    0
                };
            }
        }

        let mut unpacked_ids = [0u16; 4096];
        for col in 0..256usize {
            // Leave columns divisible by 19 completely air to exercise unresolved re-prime preservation!
            if col % 19 != 0 {
                unpacked_ids[(2 << 8) | col] = 5; // Stone
            }
        }

        let make_chunk = |enable_bulk: bool| RichMockChunk {
            min_y: -64,
            sections: vec![
                RichSection::Unpacked {
                    palette: base_palette.clone(),
                    ids: Box::new(unpacked_ids),
                },
                RichMockChunk::build_packed(8, dense_8bit_palette.clone(), &dense_8bit_ids),
                RichMockChunk::build_packed(5, dense_5bit_palette.clone(), &dense_5bit_ids),
                RichMockChunk::build_packed(4, base_palette.clone(), &cave_air_ids),
                RichSection::Uniform(RichCell::Air),
                RichMockChunk::build_packed(4, base_palette.clone(), &sparse_ids),
                RichSection::Uniform(RichCell::Air),
            ],
            enable_bulk,
        };

        let base_chunk = make_chunk(false);
        let fast_chunk = make_chunk(true);

        // Test all 6 types together AND subsets of size 1, 2, 4, plus pre-populated re-priming.
        let subsets: &[&[HeightmapType]] = &[
            &HeightmapType::ALL,
            &[HeightmapType::WorldSurfaceWg, HeightmapType::OceanFloorWg],
            &[
                HeightmapType::WorldSurface,
                HeightmapType::OceanFloor,
                HeightmapType::MotionBlocking,
                HeightmapType::MotionBlockingNoLeaves,
            ],
            &[HeightmapType::MotionBlockingNoLeaves],
        ];

        for &kinds in subsets {
            let init_maps = || -> Vec<Heightmap> {
                kinds
                    .iter()
                    .map(|&k| {
                        let mut m = Heightmap::new(k, -64, 7 * 16).unwrap();
                        // Pre-populate sentinel heights to prove unresolved columns retain old values.
                        for col in 0..256 {
                            m.data.write(col, ((col * 3 + 7) % 100) as u32);
                        }
                        m
                    })
                    .collect()
            };

            let mut base_maps = init_maps();
            let mut base_refs: Vec<&mut Heightmap> = base_maps.iter_mut().collect();
            baseline_prime(&base_chunk, &mut base_refs).unwrap();

            for isa in horizon_simd::Isa::supported_list() {
                let mut fast_maps = init_maps();
                let mut fast_refs: Vec<&mut Heightmap> = fast_maps.iter_mut().collect();
                Heightmap::prime_with_isa(&fast_chunk, &mut fast_refs, isa).unwrap();
                assert_eq!(
                    fast_maps, base_maps,
                    "Heightmap::prime_with_isa mismatch on {isa:?} for kinds={kinds:?}"
                );
            }
        }
    }

    #[test]
    fn prime_bulk_uniform_wide_bits_fallback_and_map_counts_match_baseline() {
        enum EdgeSection {
            Uniform(RichCell),
            Packed {
                palette: Vec<RichCell>,
                storage: PackedStorage,
            },
            /// Non-uniform section that returns `None` from `section_palette_ids` to exercise
            /// the per-section plane fallback inside `prime_sections_bulk`.
            NoBulk {
                cells: Box<[RichCell; 4096]>,
            },
        }
        struct EdgeChunk {
            min_y: i32,
            sections: Vec<EdgeSection>,
            enable_bulk: bool,
        }
        impl HeightmapChunk for EdgeChunk {
            type State = RichCell;
            fn min_y(&self) -> i32 {
                self.min_y
            }
            fn height(&self) -> i32 {
                self.sections.len() as i32 * 16
            }
            fn highest_section_y(&self) -> i32 {
                let top = self
                    .sections
                    .iter()
                    .rposition(|s| !matches!(s, EdgeSection::Uniform(RichCell::Air)))
                    .unwrap_or(0);
                self.min_y + top as i32 * 16
            }
            fn block_state(&self, x: i32, y: i32, z: i32) -> RichCell {
                let s = ((y - self.min_y) >> 4) as usize;
                let idx =
                    (((y - self.min_y) & 15) as usize) << 8 | ((z as usize) << 4) | (x as usize);
                match &self.sections[s] {
                    EdgeSection::Uniform(c) => *c,
                    EdgeSection::Packed { palette, storage } => palette[storage.read(idx) as usize],
                    EdgeSection::NoBulk { cells } => cells[idx],
                }
            }
            fn uniform_section(&self, section_y: i32) -> Option<RichCell> {
                if !self.enable_bulk {
                    return None;
                }
                let s = ((section_y - self.min_y) >> 4) as usize;
                match &self.sections[s] {
                    EdgeSection::Uniform(c) => Some(*c),
                    _ => None,
                }
            }
            fn section_palette_ids<'a>(
                &'a self,
                section_y: i32,
                palette_out: &mut Vec<RichCell>,
            ) -> Option<SectionIds<'a>> {
                if !self.enable_bulk {
                    return None;
                }
                let s = ((section_y - self.min_y) >> 4) as usize;
                match &self.sections[s] {
                    EdgeSection::Packed { palette, storage } => {
                        palette_out.clear();
                        palette_out.extend_from_slice(palette);
                        Some(SectionIds::Packed {
                            bits: storage.bits(),
                            words: storage.words(),
                        })
                    }
                    EdgeSection::Uniform(_) | EdgeSection::NoBulk { .. } => None,
                }
            }
        }

        let make_wide_section = |bits: u8, stride: usize| -> EdgeSection {
            let mut palette = vec![RichCell::Air; 520];
            palette[1] = RichCell::CaveAir;
            palette[7] = RichCell::Flower;
            palette[133] = RichCell::Water;
            palette[300] = RichCell::Leaves;
            palette[511] = RichCell::Stone;
            let mut storage = PackedStorage::new(bits, 4096).unwrap();
            for y in 0..16usize {
                for col in 0..256usize {
                    let idx = (y << 8) | col;
                    let id = if y == 13 && col % stride == 0 {
                        300
                    } else if y == 9 && col % (stride + 1) == 0 {
                        133
                    } else if y == 5 && col % (stride + 2) == 0 {
                        7
                    } else if y == 2 && col % (stride + 3) == 0 {
                        511
                    } else if col % 17 == 0 {
                        1
                    } else {
                        0
                    };
                    storage.write(idx, id);
                }
            }
            EdgeSection::Packed { palette, storage }
        };

        let mut no_bulk_cells = Box::new([RichCell::Air; 4096]);
        for col in 0..256usize {
            if col % 5 == 0 {
                no_bulk_cells[(11 << 8) | col] = RichCell::Leaves;
            }
            if col % 7 == 0 {
                no_bulk_cells[(4 << 8) | col] = RichCell::Water;
            }
        }

        let make_chunk = |enable_bulk: bool| EdgeChunk {
            min_y: -64,
            sections: vec![
                // Non-air uniform sections at the bottom resolve any remaining columns.
                EdgeSection::Uniform(RichCell::Stone),
                EdgeSection::Uniform(RichCell::Water),
                EdgeSection::Uniform(RichCell::Leaves),
                EdgeSection::Uniform(RichCell::CaveAir),
                // >16-bit packed storage falls through to per-section plane fallback.
                make_wide_section(17, 13),
                // 15-bit, 12-bit, and 9-bit global-palette-sized sections.
                make_wide_section(15, 11),
                make_wide_section(12, 9),
                make_wide_section(9, 7),
                // Middle non-uniform section returning `None` from `section_palette_ids`.
                EdgeSection::NoBulk {
                    cells: no_bulk_cells.clone(),
                },
                // Top non-air uniform Flower resolves WorldSurface* while leaving OceanFloor/MotionBlocking open.
                EdgeSection::Uniform(RichCell::Flower),
            ],
            enable_bulk,
        };

        let base_chunk = make_chunk(false);
        let fast_chunk = make_chunk(true);
        let height = 10 * 16;

        // Exercise maps.len() == 0, 7 (max bulk path), and 8 (<= 64 fallback path).
        let map_sets: &[&[HeightmapType]] = &[
            &[],
            &[
                HeightmapType::WorldSurfaceWg,
                HeightmapType::WorldSurface,
                HeightmapType::OceanFloorWg,
                HeightmapType::OceanFloor,
                HeightmapType::MotionBlocking,
                HeightmapType::MotionBlockingNoLeaves,
                HeightmapType::WorldSurface,
            ],
            &[
                HeightmapType::WorldSurfaceWg,
                HeightmapType::WorldSurface,
                HeightmapType::OceanFloorWg,
                HeightmapType::OceanFloor,
                HeightmapType::MotionBlocking,
                HeightmapType::MotionBlockingNoLeaves,
                HeightmapType::WorldSurface,
                HeightmapType::MotionBlocking,
            ],
        ];

        for &kinds in map_sets {
            let init = || -> Vec<Heightmap> {
                kinds
                    .iter()
                    .map(|&k| Heightmap::new(k, -64, height).unwrap())
                    .collect()
            };
            let mut base_maps = init();
            let mut base_refs: Vec<&mut Heightmap> = base_maps.iter_mut().collect();
            baseline_prime(&base_chunk, &mut base_refs).unwrap();

            for isa in horizon_simd::Isa::supported_list() {
                let mut fast_maps = init();
                let mut fast_refs: Vec<&mut Heightmap> = fast_maps.iter_mut().collect();
                Heightmap::prime_with_isa(&fast_chunk, &mut fast_refs, isa).unwrap();
                assert_eq!(
                    fast_maps,
                    base_maps,
                    "edge-case Heightmap::prime_with_isa mismatch on {isa:?} len={}",
                    kinds.len()
                );
            }
        }
    }
}
