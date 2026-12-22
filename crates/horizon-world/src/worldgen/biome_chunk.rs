//! Quart and block-resolution biome storage and section-atomic filling.
use crate::heightmap::{Heightmap, HeightmapError, HeightmapType};
use horizon_core::{
    biome::BiomeZoom,
    position::{BlockPos, ChunkPos},
};
use std::cell::Cell;
use std::collections::BTreeSet;

const FIDDLE_A: i64 = 6364136223846793005;
const FIDDLE_B: i64 = 1442695040888963407;

#[derive(Clone, Debug)]
pub struct BiomeChunk<T> {
    position: ChunkPos,
    min_y: i32,
    height: i32,
    /// Lowest quart Y (`min_y >> 2`), cached for `noise_biome`.
    quart_bottom: i32,
    /// Highest quart Y, cached for `noise_biome`.
    quart_top: i32,
    /// The different sections, each stored once: most of a chunk's sections
    /// hold one biome, often the same one.
    values: Vec<[T; 64]>,
    /// Per section, bottom up: its index in `values`.
    slots: Vec<u8>,
}

/// A chunk's baked 16×16×16 biome sections, compact until the client-side
/// paletted section is made.
#[derive(Clone, Debug)]
pub struct BlockBiomeChunk<T> {
    position: ChunkPos,
    min_y: i32,
    height: i32,
    sections: Vec<BlockBiomeSection<T>>,
}

/// One baked section. Most sections hold a single biome and a few hold a
/// handful, so only a section with more than 256 distinct biomes keeps one
/// value per block.
#[derive(Clone, Debug)]
enum BlockBiomeSection<T> {
    Uniform(T),
    /// Distinct biomes and one index into them per block, 1, 2, 4 or 8 bits
    /// wide ([`pack_indices`]): the width is told by the length.
    Paletted(Vec<T>, Box<[u8]>),
    Dense(Box<[T; 4096]>),
}

impl<T: Clone + PartialEq> BlockBiomeSection<T> {
    /// Compact a section as baked: one value per block.
    fn from_dense(values: Box<[T; 4096]>) -> Self {
        let mut palette: Vec<T> = Vec::new();
        let mut indices = [0u8; 4096];
        for (slot, value) in indices.iter_mut().zip(values.iter()) {
            let id = match palette.iter().position(|known| known == value) {
                Some(id) => id,
                None if palette.len() < 256 => {
                    palette.push(value.clone());
                    palette.len() - 1
                }
                None => return Self::Dense(values),
            };
            *slot = id as u8;
        }
        if palette.len() == 1 {
            return Self::Uniform(palette.swap_remove(0));
        }
        palette.shrink_to_fit();
        let indices = match palette.len() {
            2 => pack_indices::<1>(&indices),
            3..=4 => pack_indices::<2>(&indices),
            5..=16 => pack_indices::<4>(&indices),
            _ => Box::from(indices),
        };
        Self::Paletted(palette, indices)
    }
    fn get(&self, index: usize) -> &T {
        match self {
            Self::Uniform(value) => value,
            Self::Paletted(palette, indices) => {
                // 512, 1024, 2048 or 4096 bytes: 1, 2, 4 or 8 bits a block.
                let width = indices.len().trailing_zeros() - 9;
                let byte = indices[index >> (3 - width)];
                let shift = (index & (7 >> width)) << width;
                let mask = u8::MAX >> (8 - (1 << width));
                &palette[usize::from(byte >> shift & mask)]
            }
            Self::Dense(values) => &values[index],
        }
    }
    fn heap_bytes(&self) -> usize {
        match self {
            Self::Uniform(_) => 0,
            Self::Paletted(palette, indices) => {
                palette.capacity() * std::mem::size_of::<T>() + indices.len()
            }
            Self::Dense(_) => std::mem::size_of::<[T; 4096]>(),
        }
    }
}
/// `indices` at `BITS` bits each, the first in the lowest bits of a byte.
fn pack_indices<const BITS: usize>(indices: &[u8; 4096]) -> Box<[u8]> {
    indices
        .chunks_exact(8 / BITS)
        .map(|run| {
            run.iter()
                .rev()
                .fold(0, |byte, &index| byte << BITS | index)
        })
        .collect()
}
#[derive(Debug, PartialEq, Eq)]
pub enum BiomeFillError<E> {
    InvalidBounds,
    Resolve(E),
}
impl<E: std::fmt::Display> std::fmt::Display for BiomeFillError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidBounds => f.write_str("biome generation bounds are outside the chunk"),
            Self::Resolve(error) => error.fmt(f),
        }
    }
}
impl<E: std::error::Error + 'static> std::error::Error for BiomeFillError<E> {}
impl<T: Clone> BiomeChunk<T> {
    /// Move this chunk `[dx, dz]` chunks (a chunk standing in for an alias of itself).
    pub(crate) fn shift_chunks(&mut self, [dx, dz]: [i32; 2]) {
        self.position = ChunkPos::new(self.position.x + dx, self.position.z + dz);
    }
    /// The heap bytes of its quart cells.
    pub fn heap_bytes(&self) -> usize {
        self.values.capacity() * std::mem::size_of::<[T; 64]>() + self.slots.capacity()
    }
    /// A chunk's biome values use the same supported vertical bounds as terrain.
    /// Each section stores a dense 4×4×4 array; palette/network codecs are separate.
    pub fn new(
        position: ChunkPos,
        min_y: i32,
        height: i32,
        default: T,
    ) -> Result<Self, HeightmapError> {
        Heightmap::new(HeightmapType::WorldSurfaceWg, min_y, height)?;
        let quart_bottom = min_y >> 2;
        let section: [T; 64] = std::array::from_fn(|_| default.clone());
        Ok(Self {
            position,
            min_y,
            height,
            quart_bottom,
            quart_top: quart_bottom + (height >> 2) - 1,
            values: vec![section],
            slots: vec![0; (height / 16) as usize],
        })
    }
    /// The chunk coordinates of this biome chunk.
    #[inline]
    pub fn position(&self) -> ChunkPos {
        self.position
    }
    /// The lowest block Y stored by this biome chunk.
    #[inline]
    pub(crate) fn min_y(&self) -> i32 {
        self.min_y
    }
    /// The vertical block span stored by this biome chunk.
    #[inline]
    pub(crate) fn height(&self) -> i32 {
        self.height
    }
    pub fn section(&self, index: usize) -> Option<&[T; 64]> {
        Some(&self.values[usize::from(*self.slots.get(index)?)])
    }
    pub fn set_section(&mut self, index: usize, values: [T; 64]) -> bool
    where
        T: PartialEq,
    {
        if index >= self.slots.len() {
            return false;
        }
        self.store(index, values);
        true
    }
    /// Points section `index` at `values`, shared with any equal section.
    /// `values` keeps only what some section points at.
    fn store(&mut self, index: usize, values: [T; 64])
    where
        T: PartialEq,
    {
        let old = self.slots[index];
        let shared = self.slots.iter().filter(|&&slot| slot == old).count() > 1;
        if let Some(slot) = self.values.iter().position(|held| *held == values) {
            self.slots[index] = slot as u8;
            if !shared && slot != usize::from(old) {
                // Nothing points at `old` now: the last entry takes its place.
                self.values.swap_remove(usize::from(old));
                let moved = self.values.len() as u8;
                for slot in &mut self.slots {
                    if *slot == moved {
                        *slot = old;
                    }
                }
            }
        } else if shared {
            self.slots[index] = self.values.len() as u8;
            self.values.reserve_exact(1);
            self.values.push(values);
        } else {
            self.values[usize::from(old)] = values;
        }
    }
    /// Vanilla clamps quart Y to the chunk and wraps X/Z to the local 4×4 grid.
    /// The caller is responsible for selecting the chunk containing X/Z.
    #[inline]
    pub fn noise_biome(&self, quart: [i32; 3]) -> &T {
        let y = quart[1]
            .wrapping_sub(self.quart_bottom)
            .clamp(0, self.quart_top - self.quart_bottom);
        let slot = usize::from(self.slots[(y >> 2) as usize]);
        &self.values[slot][index(quart[0], y, quart[2])]
    }
    /// The quart Ys `noise_biome` clamps to: the lowest and the highest.
    pub fn quart_range(&self) -> (i32, i32) {
        (self.quart_bottom, self.quart_top)
    }
    /// Fill noise biomes within the generation accessor. Sections are
    /// visited bottom to top; each resolver sees X/Y/Z loop order. A failed
    /// section retains its previous values while earlier sections stay committed.
    /// This does not decorate the resolver with blending or below-zero retrogen.
    pub fn fill<E>(
        &mut self,
        min_y: i32,
        max_y: i32,
        mut resolve: impl FnMut([i32; 3]) -> Result<T, E>,
    ) -> Result<(), BiomeFillError<E>>
    where
        T: PartialEq,
    {
        self.fill_using_chunk(min_y, max_y, |quart, _| resolve(quart))
    }
    /// Decorate candidate sampling with the pinned below-zero biome policy.
    /// `upgrading` is captured once for this fill, as at native resolver creation.
    /// Keys describe holder identity; unkeyed/direct values must return `None`.
    pub fn fill_with_retrogen<E>(
        &mut self,
        min_y: i32,
        max_y: i32,
        upgrading: bool,
        resolve: impl FnMut([i32; 3]) -> Result<T, E>,
        biome_key: impl Fn(&T) -> Option<&str>,
    ) -> Result<(), BiomeFillError<E>>
    where
        T: PartialEq,
    {
        let mut resolver = crate::retrogen::RetrogenBiomeResolver::new(upgrading, resolve);
        self.fill_using_chunk(min_y, max_y, |quart, chunk| {
            resolver.sample(quart, &biome_key, |old| Ok(chunk.noise_biome(old).clone()))
        })
    }
    fn fill_using_chunk<E>(
        &mut self,
        min_y: i32,
        max_y: i32,
        mut resolve: impl FnMut([i32; 3], &Self) -> Result<T, E>,
    ) -> Result<(), BiomeFillError<E>>
    where
        T: PartialEq,
    {
        if min_y < self.min_y || max_y >= self.min_y + self.height || min_y > max_y {
            return Err(BiomeFillError::InvalidBounds);
        }
        // NoiseBiomeChunk.fillSections uses the accessor's section count as
        // the exclusive index, even when its first section is above ours.
        let start = ((min_y >> 4) - (self.min_y >> 4)) as usize;
        let count = ((max_y >> 4) - (min_y >> 4) + 1) as usize;
        for section in start..count {
            let section_y = (self.min_y >> 4) + section as i32;
            let mut values = self.values[usize::from(self.slots[section])].clone();
            fill_section_at(
                self.position.x.wrapping_shl(2),
                self.position.z.wrapping_shl(2),
                section_y,
                &mut values,
                |quart| resolve(quart, self),
            )
            .map_err(BiomeFillError::Resolve)?;
            self.store(section, values);
        }
        // A section added and merged away again leaves room behind.
        self.values.shrink_to_fit();
        Ok(())
    }
}

impl<T: Clone + PartialEq> BlockBiomeChunk<T> {
    pub fn heap_bytes(&self) -> usize {
        self.sections.capacity() * std::mem::size_of::<BlockBiomeSection<T>>()
            + self
                .sections
                .iter()
                .map(BlockBiomeSection::heap_bytes)
                .sum::<usize>()
    }
    pub fn new(
        position: ChunkPos,
        min_y: i32,
        height: i32,
        default: T,
    ) -> Result<Self, HeightmapError> {
        Heightmap::new(HeightmapType::WorldSurfaceWg, min_y, height)?;
        let section_count = (height / 16) as usize;
        Ok(Self {
            position,
            min_y,
            height,
            sections: (0..section_count)
                .map(|_| BlockBiomeSection::Uniform(default.clone()))
                .collect(),
        })
    }
    pub fn position(&self) -> ChunkPos {
        self.position
    }
    /// The biome of every block of section `index`, in x, then z, then y order of the
    /// section's 16×16×16 array (`y << 8 | z << 4 | x`).
    pub fn section(&self, index: usize) -> Option<impl Iterator<Item = &T>> {
        let section = self.sections.get(index)?;
        Some((0..4096).map(move |i| section.get(i)))
    }
    /// Returns the single biome of `index` when every block in that section shares it.
    pub fn uniform_section(&self, index: usize) -> Option<&T> {
        match self.sections.get(index)? {
            BlockBiomeSection::Uniform(value) => Some(value),
            _ => None,
        }
    }
    pub fn biome(&self, block: [i32; 3]) -> &T {
        let y = block[1].clamp(self.min_y, self.min_y + self.height - 1);
        let section = ((y - self.min_y) >> 4) as usize;
        self.sections[section].get(index_block(block[0], y, block[2]))
    }
    /// Rebuilds the whole section: not for per-block loops.
    pub fn set(&mut self, block: [i32; 3], value: T) {
        let y = block[1].clamp(self.min_y, self.min_y + self.height - 1);
        let section = ((y - self.min_y) >> 4) as usize;
        let index = index_block(block[0], y, block[2]);
        let slot = &mut self.sections[section];
        let mut values: Box<[T; 4096]> = Box::new(std::array::from_fn(|i| slot.get(i).clone()));
        values[index] = value;
        *slot = BlockBiomeSection::from_dense(values);
    }
}

/// Bake the 26.4 `CachedChunkBiomeResolver` result for one chunk. The source
/// closure receives absolute quart coordinates, including the one-cell margin
/// around the target chunk.
pub fn bake_block_biomes<T: Clone + PartialEq>(
    position: ChunkPos,
    min_y: i32,
    height: i32,
    seed: i64,
    mut noise_biome: impl FnMut([i32; 3]) -> T,
) -> Result<BlockBiomeChunk<T>, HeightmapError> {
    Heightmap::new(HeightmapType::WorldSurfaceWg, min_y, height)?;
    let min_quart = [
        position.x.wrapping_mul(4).wrapping_sub(1),
        (min_y >> 2).wrapping_sub(1),
        position.z.wrapping_mul(4).wrapping_sub(1),
    ];
    let y_size = (height / 4 + 2) as usize;
    let total_cells = 6 * 6 * y_size;
    let mut noise = Vec::with_capacity(total_cells);
    for x in 0..6 {
        for z in 0..6 {
            for y in 0..y_size {
                let quart = [
                    min_quart[0].wrapping_add(x),
                    min_quart[1].wrapping_add(y as i32),
                    min_quart[2].wrapping_add(z),
                ];
                noise.push(noise_biome(quart));
            }
        }
    }
    let idx = |x: usize, y: usize, z: usize| -> usize { (x * 6 + z) * y_size + y };
    let mut fiddles: Vec<Option<[f64; 3]>> = vec![None; total_cells];
    let mut fiddle_at = |x: usize, y: usize, z: usize| -> [f64; 3] {
        let slot = idx(x, y, z);
        if let Some(cached) = fiddles[slot] {
            return cached;
        }
        let quart = [
            min_quart[0].wrapping_add(x as i32),
            min_quart[1].wrapping_add(y as i32),
            min_quart[2].wrapping_add(z as i32),
        ];
        let mut mixed = prepare_fiddle_seed(seed, quart);
        let xf = fiddle_value(mixed);
        mixed = next_fiddle_seed(seed, mixed);
        let yf = fiddle_value(mixed);
        mixed = next_fiddle_seed(seed, mixed);
        let zf = fiddle_value(mixed);
        let computed = [xf, yf, zf];
        fiddles[slot] = Some(computed);
        computed
    };

    const CELL_SPAN: [(usize, usize); 5] = [(0, 2), (2, 6), (6, 10), (10, 14), (14, 16)];
    let section_count = (height / 16) as usize;
    let mut sections = Vec::with_capacity(section_count);

    for sec_idx in 0..section_count {
        let qy_base = sec_idx * 4;
        let first = &noise[idx(0, qy_base, 0)];
        let section_uniform = (0..6).all(|qx| {
            (0..6).all(|qz| (qy_base..qy_base + 6).all(|qy| &noise[idx(qx, qy, qz)] == first))
        });
        if section_uniform {
            sections.push(BlockBiomeSection::Uniform(first.clone()));
            continue;
        }

        let mut sec: Box<[T; 4096]> = Box::new(std::array::from_fn(|_| first.clone()));
        for (cy_cell, &(ly0, ly1)) in CELL_SPAN.iter().enumerate() {
            let cy = qy_base + cy_cell;
            for (cz_cell, &(lz0, lz1)) in CELL_SPAN.iter().enumerate() {
                for (cx_cell, &(lx0, lx1)) in CELL_SPAN.iter().enumerate() {
                    let corners: [&T; 8] = std::array::from_fn(|corner| {
                        let ox = (corner >> 2) & 1;
                        let oy = (corner >> 1) & 1;
                        let oz = corner & 1;
                        &noise[idx(cx_cell + ox, cy + oy, cz_cell + oz)]
                    });
                    if corners[1..].iter().all(|c| *c == corners[0]) {
                        let value = corners[0];
                        for ly in ly0..ly1 {
                            for lz in lz0..lz1 {
                                let row = (ly << 8) | (lz << 4);
                                for lx in lx0..lx1 {
                                    sec[row | lx] = value.clone();
                                }
                            }
                        }
                        continue;
                    }
                    let corner_fiddles: [[f64; 3]; 8] = std::array::from_fn(|corner| {
                        let ox = (corner >> 2) & 1;
                        let oy = (corner >> 1) & 1;
                        let oz = corner & 1;
                        fiddle_at(cx_cell + ox, cy + oy, cz_cell + oz)
                    });
                    for ly in ly0..ly1 {
                        let fy = f64::from((ly as i32 - 2) & 3) / 4.0;
                        for lz in lz0..lz1 {
                            let fz = f64::from((lz as i32 - 2) & 3) / 4.0;
                            let row = (ly << 8) | (lz << 4);
                            for lx in lx0..lx1 {
                                let fx = f64::from((lx as i32 - 2) & 3) / 4.0;
                                let mut selected = 0;
                                let mut best = f64::INFINITY;
                                for (corner, f) in corner_fiddles.iter().enumerate() {
                                    let dx = (fx - f64::from(((corner >> 2) & 1) as u8)) + f[0];
                                    let dy = (fy - f64::from(((corner >> 1) & 1) as u8)) + f[1];
                                    let dz = (fz - f64::from((corner & 1) as u8)) + f[2];
                                    let distance = dz * dz + dy * dy + dx * dx;
                                    if best > distance {
                                        best = distance;
                                        selected = corner;
                                    }
                                }
                                sec[row | lx] = corners[selected].clone();
                            }
                        }
                    }
                }
            }
        }
        sections.push(BlockBiomeSection::from_dense(sec));
    }

    Ok(BlockBiomeChunk {
        position,
        min_y,
        height,
        sections,
    })
}

fn prepare_fiddle_seed(seed: i64, [x, y, z]: [i32; 3]) -> i64 {
    // BiomeManager.prepareFiddleSeed mixes the three coordinates twice.
    [x, y, z, x, y, z]
        .into_iter()
        .fold(seed, |mixed, coordinate| {
            next_fiddle_seed(i64::from(coordinate), mixed)
        })
}

fn next_fiddle_seed(seed: i64, mixed: i64) -> i64 {
    mixed
        .wrapping_mul(mixed.wrapping_mul(FIDDLE_A).wrapping_add(FIDDLE_B))
        .wrapping_add(seed)
}

fn fiddle_value(seed: i64) -> f64 {
    (((seed >> 24) & 1023) as f64 / 1024.0 - 0.5) * 0.9
}

fn index_block(x: i32, y: i32, z: i32) -> usize {
    (((y & 15) << 8) | ((z & 15) << 4) | (x & 15)) as usize
}

/// `LevelChunkSection.fillBiomesFromNoise`: resolve a section in x, y, z order.
pub fn fill_section<T, E>(
    position: ChunkPos,
    section_y: i32,
    values: &mut [T; 64],
    resolve: impl FnMut([i32; 3]) -> Result<T, E>,
) -> Result<(), E> {
    let x = position.x.wrapping_shl(4) >> 2;
    let z = position.z.wrapping_shl(4) >> 2;
    fill_section_at(x, z, section_y, values, resolve)
}
/// [`fill_section`] from the section's first quart X and Z.
fn fill_section_at<T, E>(
    x: i32,
    z: i32,
    section_y: i32,
    values: &mut [T; 64],
    mut resolve: impl FnMut([i32; 3]) -> Result<T, E>,
) -> Result<(), E> {
    for dx in 0..4 {
        for dy in 0..4 {
            for dz in 0..4 {
                let quart = [
                    x.wrapping_add(dx),
                    section_y.wrapping_shl(2).wrapping_add(dy),
                    z.wrapping_add(dz),
                ];
                values[index(dx, dy, dz)] = resolve(quart)?;
            }
        }
    }
    Ok(())
}
fn index(x: i32, y: i32, z: i32) -> usize {
    (((y & 3) << 4) | ((z & 3) << 2) | (x & 3)) as usize
}

/// Resident biome sections shared by decoration selection and block biome zoom.
/// The seed is already obfuscated, as for `BiomeZoom` and the client protocol.
pub struct BiomeRegion<T> {
    /// Sorted by chunk position. Regions hold a handful of chunks (a 3x3
    /// neighbourhood), so a binary search over a Vec beats tree node walks.
    chunks: Vec<BiomeChunk<T>>,
    zoom: BiomeZoom,
    /// Index of the chunk the last lookup found (regions are queried in
    /// bursts against one chunk); `usize::MAX` until the first hit. Chunk
    /// positions never change, so the cached index stays valid.
    last_chunk: Cell<usize>,
    /// Quart cell of the cached corner jitter below.
    jitter_base: Cell<[i32; 3]>,
    jitter: Cell<[[f64; 3]; 8]>,
    jitter_valid: Cell<bool>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiomeRegionError {
    InvalidChunks,
    MissingChunk(ChunkPos),
}
impl std::fmt::Display for BiomeRegionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for BiomeRegionError {}
impl<T: Clone> BiomeRegion<T> {
    pub fn new(chunks: Vec<BiomeChunk<T>>, obfuscated_seed: i64) -> Result<Self, BiomeRegionError> {
        if chunks.is_empty() || chunks.len() > 4096 {
            return Err(BiomeRegionError::InvalidChunks);
        }
        let min = chunks[0].min_y;
        let height = chunks[0].height;
        if chunks
            .iter()
            .any(|chunk| chunk.min_y != min || chunk.height != height)
        {
            return Err(BiomeRegionError::InvalidChunks);
        }
        let mut chunks = chunks;
        chunks.sort_unstable_by_key(|chunk| (chunk.position.x, chunk.position.z));
        if chunks.windows(2).any(|pair| {
            (pair[0].position.x, pair[0].position.z) == (pair[1].position.x, pair[1].position.z)
        }) {
            return Err(BiomeRegionError::InvalidChunks);
        }
        Ok(Self {
            chunks,
            zoom: BiomeZoom::new(obfuscated_seed),
            last_chunk: Cell::new(usize::MAX),
            jitter_base: Cell::new([0; 3]),
            jitter: Cell::new([[0.0; 3]; 8]),
            jitter_valid: Cell::new(false),
        })
    }
    fn chunk_index(&self, p: ChunkPos) -> Result<usize, BiomeRegionError> {
        let key = (p.x, p.z);
        let last = self.last_chunk.get();
        if let Some(chunk) = self.chunks.get(last)
            && (chunk.position.x, chunk.position.z) == key
        {
            return Ok(last);
        }
        match self
            .chunks
            .binary_search_by_key(&key, |chunk| (chunk.position.x, chunk.position.z))
        {
            Ok(index) => {
                self.last_chunk.set(index);
                Ok(index)
            }
            Err(_) => Err(BiomeRegionError::MissingChunk(p)),
        }
    }
    pub fn chunk(&self, p: ChunkPos) -> Result<&BiomeChunk<T>, BiomeRegionError> {
        Ok(&self.chunks[self.chunk_index(p)?])
    }
    pub fn chunk_mut(&mut self, p: ChunkPos) -> Result<&mut BiomeChunk<T>, BiomeRegionError> {
        let index = self.chunk_index(p)?;
        Ok(&mut self.chunks[index])
    }
    pub fn noise_biome(&self, quart: [i32; 3]) -> Result<&T, BiomeRegionError> {
        Ok(self
            .chunk(ChunkPos::new(quart[0] >> 2, quart[2] >> 2))?
            .noise_biome(quart))
    }
    pub fn biome(&self, block: BlockPos) -> Result<&T, BiomeRegionError> {
        self.noise_biome(self.quart_at_block(block))
    }
    pub fn quart_at_block(&self, block: BlockPos) -> [i32; 3] {
        // Blocks of one quart cell share its corner jitter: only the
        // eight-corner distance choice is per block, instead of re-mixing
        // all eight corners per block. Same choice `quart_at_block` on
        // `BiomeZoom` makes for the cell (see its `corner_jitter` test).
        let base = [block.x, block.y, block.z].map(|v| v.wrapping_sub(2) >> 2);
        let jitter = if self.jitter_valid.get() && self.jitter_base.get() == base {
            self.jitter.get()
        } else {
            let jitter = self.zoom.corner_jitter(base);
            self.jitter.set(jitter);
            self.jitter_base.set(base);
            self.jitter_valid.set(true);
            jitter
        };
        let corner = BiomeZoom::select_corner(block, &jitter);
        [
            base[0].wrapping_add(((corner >> 2) & 1) as i32),
            base[1].wrapping_add(((corner >> 1) & 1) as i32),
            base[2].wrapping_add((corner & 1) as i32),
        ]
    }
    pub fn zoom(&self) -> BiomeZoom {
        self.zoom
    }
    /// Distinct values currently stored anywhere in the chunk. The result is
    /// sorted by biome identity; callers must not use this order as registry order.
    pub fn present_in_chunk(&self, p: ChunkPos) -> Result<Vec<T>, BiomeRegionError>
    where
        T: Ord,
    {
        Ok(self
            .chunk(p)?
            .values
            .iter()
            .flatten()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Equal sections are stored once: each section still reads back what was
    /// last set, and a value no section holds is gone.
    #[test]
    fn shared_sections_read_back_what_was_set() {
        let mut chunk = BiomeChunk::new(ChunkPos::new(0, 0), 0, 64, 0u32).unwrap();
        let mut expected = [0u32; 4];
        for (section, value) in [
            (0, 1),
            (1, 1),
            (2, 2),
            (3, 2),
            (0, 3),
            (2, 3),
            (3, 1),
            (1, 3),
            (3, 3),
        ] {
            assert!(chunk.set_section(section, [value; 64]));
            expected[section] = value;
            for (section, &value) in expected.iter().enumerate() {
                assert_eq!(chunk.section(section), Some(&[value; 64]));
                assert_eq!(chunk.noise_biome([0, section as i32 * 4, 0]), &value);
            }
            let mut present = expected.to_vec();
            present.sort_unstable();
            present.dedup();
            assert_eq!(chunk.values.len(), present.len());
        }
        assert!(!chunk.set_section(4, [9; 64]));
    }

    #[test]
    fn a_baked_section_reads_back_at_the_index_width_its_palette_needs() {
        // Distinct biomes, and the bytes of one index per block at the fewest
        // bits among 1, 2, 4 and 8 that hold them.
        for (distinct, bytes) in [
            (2, 512),
            (3, 1024),
            (4, 1024),
            (5, 2048),
            (16, 2048),
            (17, 4096),
        ] {
            let values: Box<[u16; 4096]> = Box::new(std::array::from_fn(|i| {
                ((i * 7 + i / 16) % distinct) as u16
            }));
            let section = BlockBiomeSection::from_dense(values.clone());
            assert!(
                (0..4096).all(|i| *section.get(i) == values[i]),
                "{distinct}"
            );
            let BlockBiomeSection::Paletted(palette, indices) = section else {
                panic!("{distinct} biomes are paletted");
            };
            assert_eq!((palette.len(), indices.len()), (distinct, bytes));
        }
    }

    #[test]
    fn bake_block_biomes_matches_biome_zoom_and_stays_in_margin() {
        let min_y: i32 = -64;
        let height: i32 = 32;
        let seed = 0x1234_5678_9abc_def0_u64 as i64;
        for pos in [
            ChunkPos::new(-3, 7),
            ChunkPos::new(i32::MAX / 16 - 1, i32::MIN / 16 + 1),
        ] {
            let min_quart = [
                pos.x.wrapping_mul(4).wrapping_sub(1),
                (min_y >> 2).wrapping_sub(1),
                pos.z.wrapping_mul(4).wrapping_sub(1),
            ];
            let quart_biome = |q: [i32; 3]| -> u32 {
                let h = q[0]
                    .wrapping_mul(31)
                    .wrapping_add(q[1].wrapping_mul(17))
                    .wrapping_add(q[2].wrapping_mul(13));
                (h.rem_euclid(5)) as u32
            };
            let baked = bake_block_biomes(pos, min_y, height, seed, |q| {
                assert!(
                    (0..6).contains(&q[0].wrapping_sub(min_quart[0]))
                        && (0..(height / 4 + 2)).contains(&q[1].wrapping_sub(min_quart[1]))
                        && (0..6).contains(&q[2].wrapping_sub(min_quart[2])),
                    "queried outside 1-cell margin: {q:?} for {pos:?}"
                );
                quart_biome(q)
            })
            .unwrap();
            let zoom = BiomeZoom::new(seed);
            for y in min_y..min_y + height {
                for z in 0..16 {
                    for x in 0..16 {
                        let block = BlockPos::new(
                            pos.x.wrapping_mul(16).wrapping_add(x),
                            y,
                            pos.z.wrapping_mul(16).wrapping_add(z),
                        );
                        let expected = quart_biome(zoom.quart_at_block(block));
                        assert_eq!(
                            *baked.biome([block.x, block.y, block.z]),
                            expected,
                            "mismatch at {block:?} in {pos:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn compact_sections_read_back_like_the_zoomed_quart_biomes() {
        let pos = ChunkPos::new(2, 9);
        let seed = 7;
        let quart_biome = |q: [i32; 3]| (q[0] + q[2] + q[1] / 3).rem_euclid(4) as u32;
        let mut baked = bake_block_biomes(pos, 0, 32, seed, quart_biome).unwrap();
        let zoom = BiomeZoom::new(seed);
        let expected =
            |x: i32, y: i32, z: i32| quart_biome(zoom.quart_at_block(BlockPos::new(x, y, z)));
        baked.set([33, 20, 150], 9);
        for si in 0..2 {
            let values: Vec<u32> = baked.section(si).unwrap().copied().collect();
            for (i, value) in values.iter().enumerate() {
                let (x, z, y) = (
                    pos.x * 16 + (i & 15) as i32,
                    pos.z * 16 + ((i >> 4) & 15) as i32,
                    si as i32 * 16 + (i >> 8) as i32,
                );
                let want = if [x, y, z] == [33, 20, 150] {
                    9
                } else {
                    expected(x, y, z)
                };
                assert_eq!(*value, want, "section {si} index {i}");
            }
        }
        assert_eq!(baked.uniform_section(1), None);
    }

    #[test]
    fn from_dense_keeps_every_value_at_the_palette_limit() {
        for distinct in [1usize, 2, 256, 257, 4096] {
            let dense: Box<[u32; 4096]> =
                Box::new(std::array::from_fn(|i| (i * 7 % distinct) as u32 + 1000));
            let section = BlockBiomeSection::from_dense(dense.clone());
            match (distinct, &section) {
                (1, BlockBiomeSection::Uniform(_)) => {}
                (2 | 256, BlockBiomeSection::Paletted(..)) => {}
                (257 | 4096, BlockBiomeSection::Dense(_)) => {}
                _ => panic!("{distinct} distinct values stored as {section:?}"),
            }
            for i in 0..4096 {
                assert_eq!(*section.get(i), dense[i], "{distinct} distinct, index {i}");
            }
        }
    }

    #[test]
    fn bake_block_biomes_uniform_section_fast_path() {
        let pos = ChunkPos::new(5, -5);
        let baked =
            bake_block_biomes(pos, 0, 48, 99, |q| if q[1] >= 6 { 7u32 } else { 3u32 }).unwrap();
        assert_eq!(baked.uniform_section(0), Some(&3));
        assert_eq!(baked.uniform_section(1), None);
        assert_eq!(baked.uniform_section(2), Some(&7));
        assert_eq!(*baked.biome([80, 0, -80]), 3);
        assert_eq!(*baked.biome([80, 32, -80]), 7);
    }
}
