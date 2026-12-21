//! Chunk column payloads: ClientboundLevelChunkPacketData (heightmaps, the
//! serialized LevelChunkSections with their PalettedContainers, block
//! entities) and ClientboundLightUpdatePacketData (sky/block DataLayers).
use crate::{
    Error, Result,
    buf::{BitSet, Bytes, Codec, Longs, Reader, VarInt, Writer},
    packet,
};
use horizon_core::nbt::Tag;

/// Blocks and 26.4's biomes: 16^3 entries per section; noise biomes (every
/// biome container before 26.4): 4^3.
pub const BLOCKS: usize = 4096;
pub const BIOMES: usize = 64;

/// Which palette Strategy a container uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    /// Strategy.createForBlockStates.
    Blocks,
    /// 26.4's Strategy.createForNoiseBiomes, which is what createForBiomes was through 26.3: one
    /// biome per quart cell. Older servers and clients send their sections' biomes in it.
    Biomes,
    /// 26.4's Strategy.createForBiomes: one biome per block, which the pinned
    /// `LevelChunkSection.write` and `ClientboundChunksBiomesPacket` send.
    BlockBiomes,
}
impl Strategy {
    pub fn entries(self) -> usize {
        match self {
            Self::Blocks | Self::BlockBiomes => BLOCKS,
            Self::Biomes => BIOMES,
        }
    }
    /// getConfigurationForBitCount: (uses a palette, bits in storage).
    fn configuration(self, bits: u8, global_bits: u8) -> (bool, u8) {
        match (self, bits) {
            (_, 0) => (true, 0),
            (Self::Blocks, 1..=4) => (true, 4),
            (Self::Blocks, 5..=8) => (true, bits),
            (Self::Biomes, 1..=3) | (Self::BlockBiomes, 1..=8) => (true, bits),
            _ => (false, global_bits.max(bits)),
        }
    }
}

/// SimpleBitStorage: `64 / bits` values per long, never spanning longs.
/// `bits` above 32 (or 64+) would make `64 / bits` zero and shift by
/// 64+; the wire path rejects them, but this is `pub` and `Paletted`
/// fields are `pub`, so the accessor defends itself.
pub fn storage_get(data: &[i64], bits: u8, i: usize) -> u32 {
    if bits == 0 || bits > 32 {
        return 0;
    }
    let per = 64 / bits as usize;
    let (cell, offset) = (i / per, (i % per) * bits as usize);
    data.get(cell)
        .map_or(0, |&l| ((l as u64 >> offset) & ((1u64 << bits) - 1)) as u32)
}
pub fn storage_len(bits: u8, entries: usize) -> usize {
    if bits == 0 || bits > 32 {
        0
    } else {
        entries.div_ceil(64 / bits as usize)
    }
}

/// SimpleBitStorage's longs for `values` at `bits` each, a long at a time.
fn pack<T>(values: &[T], bits: u8, id: impl Fn(&T) -> u64) -> Vec<i64> {
    let per = 64 / bits as usize;
    let mut data = Vec::with_capacity(values.len().div_ceil(per));
    for word in values.chunks(per) {
        let mut w = 0u64;
        let mut shift = 0u32;
        for v in word {
            w |= id(v) << shift;
            shift += u32::from(bits);
        }
        data.push(w as i64);
    }
    data
}

/// [`pack`] of palette indices as they are, with the entry width a compile-time constant for the widths a section
/// uses (shifts that are constants, a word's entries unrolled), and the run-time width for any other.
fn pack_ids(ids: &[u32], bits: u8) -> Vec<i64> {
    fn fixed<const BITS: usize>(ids: &[u32]) -> Vec<i64> {
        let per = 64 / BITS;
        let mut data = Vec::with_capacity(ids.len().div_ceil(per));
        let mut words = ids.chunks_exact(per);
        for word in &mut words {
            let mut w = 0u64;
            for (k, &id) in word.iter().enumerate() {
                w |= u64::from(id) << (k * BITS);
            }
            data.push(w as i64);
        }
        let last = words.remainder();
        if !last.is_empty() {
            let mut w = 0u64;
            for (k, &id) in last.iter().enumerate() {
                w |= u64::from(id) << (k * BITS);
            }
            data.push(w as i64);
        }
        data
    }
    match bits {
        1 => fixed::<1>(ids),
        2 => fixed::<2>(ids),
        3 => fixed::<3>(ids),
        4 => fixed::<4>(ids),
        5 => fixed::<5>(ids),
        6 => fixed::<6>(ids),
        7 => fixed::<7>(ids),
        8 => fixed::<8>(ids),
        _ => pack(ids, bits, |&id| u64::from(id)),
    }
}

/// One PalettedContainer as sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Paletted {
    /// Bits per entry as written (Data.storage.getBits()).
    pub bits: u8,
    /// Palette entries (registry ids); empty for the global palette.
    pub palette: Vec<i32>,
    pub data: Vec<i64>,
}
impl Paletted {
    pub fn read(r: &mut Reader, strategy: Strategy, global_bits: u8) -> Result<Self> {
        Self::read_layout(r, strategy, global_bits, false)
    }
    /// PalettedContainer.Data.write before 1.21.5 wrote a VarInt long count before the storage.
    pub(crate) fn read_prefixed(
        r: &mut Reader,
        strategy: Strategy,
        global_bits: u8,
    ) -> Result<Self> {
        Self::read_layout(r, strategy, global_bits, true)
    }
    fn read_layout(
        r: &mut Reader,
        strategy: Strategy,
        global_bits: u8,
        prefixed: bool,
    ) -> Result<Self> {
        let wire = r.u8()?;
        let (has_palette, bits) = strategy.configuration(wire, global_bits);
        // SimpleBitStorage holds 1 to 32 bits; wider wire values would
        // divide by zero or overflow a shift.
        if bits > 32 {
            return Err(Error::new(format!("{bits} bits per entry, more than 32")));
        }
        let palette = if !has_palette {
            Vec::new()
        } else if bits == 0 {
            vec![r.varint()?]
        } else {
            let n = r.count(1 << bits)?;
            let mut palette = r.vec_for(n)?;
            for _ in 0..n {
                Reader::grow_charged(&mut palette, n);
                palette.push(r.varint()?);
            }
            palette
        };
        let n = storage_len(bits, strategy.entries());
        if prefixed && r.count(r.remaining() / 8)? != n {
            return Err(Error::new(
                "palette long count disagrees with its bits per entry",
            ));
        }
        // `fixed_longs` reads one long at a time through `Reader::i64`;
        // with the count already validated against what is left, take the
        // whole run at once and convert it in bulk. Same charge and error.
        if r.remaining() / 8 < n {
            return Err(Error::new("fixed long array past the end"));
        }
        r.charge(n * 8)?;
        let bytes = r.bytes(n * 8)?;
        let data = bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|&chunk| i64::from_be_bytes(chunk))
            .collect();
        Ok(Self {
            bits,
            palette,
            data,
        })
    }
    pub fn write(&self, w: &mut Writer) {
        w.u8(self.bits);
        if !self.palette.is_empty() {
            if self.bits != 0 {
                w.varint(self.palette.len() as i32);
            }
            for &p in &self.palette {
                w.varint(p);
            }
        }
        for &l in &self.data {
            w.i64(l);
        }
    }
    /// The bytes [`Self::write`] emits, so a writer can reserve them once.
    pub fn wire_size(&self) -> usize {
        let palette = if self.palette.is_empty() {
            0
        } else {
            usize::from(self.bits != 0) * crate::buf::varint_size(self.palette.len() as i32)
                + self
                    .palette
                    .iter()
                    .map(|&p| crate::buf::varint_size(p))
                    .sum::<usize>()
        };
        1 + palette + self.data.len() * 8
    }
    /// The registry id at entry `i` ((y * 16 + z) * 16 + x for blocks).
    pub fn get(&self, i: usize) -> i32 {
        if self.bits == 0 {
            return self.palette.first().copied().unwrap_or(0);
        }
        let v = storage_get(&self.data, self.bits, i);
        if self.palette.is_empty() {
            v as i32
        } else {
            self.palette.get(v as usize).copied().unwrap_or(0)
        }
    }
    /// Pack values the way the server's container would have grown:
    /// the smallest configuration for the number of distinct values.
    pub fn from_values(values: &[i32], strategy: Strategy, global_bits: u8) -> Self {
        // Palette indices by value, in first-seen order: a table over the
        // value range (registry ids are small), kept per thread and cleared
        // after use, with the previous value remembered, since neighbouring
        // blocks repeat.
        thread_local! {
            static INDEX: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        let max = values.iter().copied().max().unwrap_or(0);
        if values.iter().any(|&v| v < 0) || max >= 1 << 20 {
            return Self::from_values_slow(values, strategy, global_bits);
        }
        INDEX.with_borrow_mut(|index| {
            if index.len() <= max as usize {
                index.resize(max as usize + 1, u32::MAX);
            }
            // First pass: the palette, in first-seen order. The index table
            // stays populated for the packing below, so no per-entry id
            // vector is materialised.
            let mut palette: Vec<i32> = Vec::new();
            let mut last = -1i32;
            for &v in values {
                if v != last {
                    let slot = &mut index[v as usize];
                    if *slot == u32::MAX {
                        *slot = palette.len() as u32;
                        palette.push(v);
                    }
                    last = v;
                }
            }
            let needed = if palette.len() <= 1 {
                0
            } else {
                (usize::BITS - (palette.len() - 1).leading_zeros()) as u8
            };
            let (has_palette, bits) = strategy.configuration(needed, global_bits);
            // Clear the index table even if packing panics (a `global_bits`
            // of 64+ makes `64 / bits` zero there), so a caught panic cannot
            // leave stale palette slots for the next call on this thread.
            let data = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if bits == 0 {
                    Vec::new()
                } else if has_palette {
                    let per = 64 / bits as usize;
                    let mut data = Vec::with_capacity(values.len().div_ceil(per));
                    let (mut last, mut last_id) = (-1i32, 0u64);
                    for word in values.chunks(per) {
                        let mut w = 0u64;
                        let mut shift = 0u32;
                        for &v in word {
                            if v != last {
                                (last, last_id) = (v, u64::from(index[v as usize]));
                            }
                            w |= last_id << shift;
                            shift += u32::from(bits);
                        }
                        data.push(w as i64);
                    }
                    data
                } else {
                    pack(values, bits, |&v| v as u64)
                }
            }));
            for &v in &palette {
                index[v as usize] = u32::MAX;
            }
            let data = data.unwrap_or_else(|payload| std::panic::resume_unwind(payload));
            if bits == 0 {
                Self {
                    bits: 0,
                    palette: vec![palette.first().copied().unwrap_or(0)],
                    data,
                }
            } else {
                Self {
                    bits,
                    palette: if has_palette { palette } else { Vec::new() },
                    data,
                }
            }
        })
    }

    /// `from_values` from what it finds first: the distinct values in
    /// first-seen order, and each entry's index among them.
    pub fn from_palette(
        palette: Vec<i32>,
        ids: &[u32],
        strategy: Strategy,
        global_bits: u8,
    ) -> Self {
        let needed = if palette.len() <= 1 {
            0
        } else {
            (usize::BITS - (palette.len() - 1).leading_zeros()) as u8
        };
        let (has_palette, bits) = strategy.configuration(needed, global_bits);
        if bits == 0 {
            return Self {
                bits: 0,
                palette: vec![palette.first().copied().unwrap_or(0)],
                data: Vec::new(),
            };
        }
        let data = if has_palette {
            pack_ids(ids, bits)
        } else {
            pack(ids, bits, |&id| palette[id as usize] as u64)
        };
        Self {
            bits,
            palette: if has_palette { palette } else { Vec::new() },
            data,
        }
    }

    /// `from_values` for any values: linear palette searches.
    fn from_values_slow(values: &[i32], strategy: Strategy, global_bits: u8) -> Self {
        let mut palette: Vec<i32> = Vec::new();
        for &v in values {
            if !palette.contains(&v) {
                palette.push(v);
            }
        }
        let needed = if palette.len() <= 1 {
            0
        } else {
            (usize::BITS - (palette.len() - 1).leading_zeros()) as u8
        };
        let (has_palette, bits) = strategy.configuration(needed, global_bits);
        if bits == 0 {
            return Self {
                bits: 0,
                palette: vec![palette.first().copied().unwrap_or(0)],
                data: Vec::new(),
            };
        }
        let mut data = vec![0i64; storage_len(bits, values.len())];
        let per = 64 / bits as usize;
        for (i, &v) in values.iter().enumerate() {
            let id = if has_palette {
                palette.iter().position(|&p| p == v).unwrap_or(0) as u64
            } else {
                v as u64
            };
            data[i / per] |= (id << ((i % per) * bits as usize)) as i64;
        }
        Self {
            bits,
            palette: if has_palette { palette } else { Vec::new() },
            data,
        }
    }
}

/// A 26.4 section's biomes (one per block, zoomed by the server) as the per-quart container a client
/// through 26.3 reads and zooms itself. Each quart cell takes the biome of its block `4 * q + 2` on every
/// axis: `BiomeManager.getBiome` looks there from the cell's own corner, so the cell's noise biome is
/// almost always the one that block holds. Exact only where no biome border passes. `global_bits` is the
/// client's own global biome width (`Mth.ceillog2` of its biome count): past 8 biomes in one section the
/// container goes global, and the client reads as many longs as its width needs, whatever the wire says.
pub fn noise_biomes_of(blocks: &Paletted, global_bits: u8) -> Paletted {
    if blocks.bits == 0 {
        return blocks.clone();
    }
    let values: Vec<i32> = (0..BIOMES)
        .map(|q| {
            let (x, z, y) = (q & 3, q >> 2 & 3, q >> 4);
            blocks.get((4 * y + 2) << 8 | (4 * z + 2) << 4 | (4 * x + 2))
        })
        .collect();
    Paletted::from_values(&values, Strategy::Biomes, global_bits)
}

/// LevelChunkSection.write.
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub non_empty: i16,
    pub fluids: i16,
    pub states: Paletted,
    pub biomes: Paletted,
}
impl Section {
    /// The pinned layout: a biome per block.
    pub fn read(r: &mut Reader, block_bits: u8, biome_bits: u8) -> Result<Self> {
        Self::read_with(r, block_bits, Strategy::BlockBiomes, biome_bits)
    }
    /// The layout through 26.3: a biome per quart cell.
    pub fn read_noise(r: &mut Reader, block_bits: u8, biome_bits: u8) -> Result<Self> {
        Self::read_with(r, block_bits, Strategy::Biomes, biome_bits)
    }
    pub fn read_with(
        r: &mut Reader,
        block_bits: u8,
        biomes: Strategy,
        biome_bits: u8,
    ) -> Result<Self> {
        Ok(Self {
            non_empty: r.i16()?,
            fluids: r.i16()?,
            states: Paletted::read(r, Strategy::Blocks, block_bits)?,
            biomes: Paletted::read(r, biomes, biome_bits)?,
        })
    }
    pub fn write(&self, w: &mut Writer) {
        w.i16(self.non_empty);
        w.i16(self.fluids);
        self.states.write(w);
        self.biomes.write(w);
    }
    /// The bytes [`Self::write`] emits, so a writer can reserve them once.
    pub fn wire_size(&self) -> usize {
        4 + self.states.wire_size() + self.biomes.wire_size()
    }
}

packet!(
    /// ClientboundLevelChunkPacketData.BlockEntityInfo.
    BlockEntityInfo {
        packed_xz: i8 => crate::buf::Byte,
        y: i16 => crate::buf::Short,
        kind: i32 => VarInt,
        tag: Tag => crate::buf::Nbt,
    }
);
/// Heightmap type id with its packed long array.
pub struct Heightmaps;
impl Codec<Vec<(i32, Vec<i64>)>> for Heightmaps {
    fn read(r: &mut Reader) -> Result<Vec<(i32, Vec<i64>)>> {
        r.collect(16, |r| Ok((r.varint()?, r.long_array()?)))
    }
    fn write(v: &Vec<(i32, Vec<i64>)>, w: &mut Writer) {
        w.varint(v.len() as i32);
        for (kind, data) in v {
            w.varint(*kind);
            Longs::write(data, w);
        }
    }
}
packet!(
    /// ClientboundLevelChunkPacketData.
    ChunkData {
        heightmaps: Vec<(i32, Vec<i64>)> => Heightmaps,
        buffer: Vec<u8> => Bytes,
        block_entities: Vec<BlockEntityInfo> => crate::buf::List<BlockEntityInfo>,
    }
);
impl ChunkData {
    /// Decode `count` sections from the buffer.
    pub fn sections(&self, count: usize, block_bits: u8, biome_bits: u8) -> Result<Vec<Section>> {
        self.sections_with(count, block_bits, Strategy::BlockBiomes, biome_bits)
    }
    /// Decode `count` sections whose biomes are per quart cell: an older server's column, which the
    /// adapter passes on with its biomes as they came (`adapter::translate::chunk`).
    pub fn noise_sections(
        &self,
        count: usize,
        block_bits: u8,
        biome_bits: u8,
    ) -> Result<Vec<Section>> {
        self.sections_with(count, block_bits, Strategy::Biomes, biome_bits)
    }
    fn sections_with(
        &self,
        count: usize,
        block_bits: u8,
        biomes: Strategy,
        biome_bits: u8,
    ) -> Result<Vec<Section>> {
        let mut r = Reader::new(&self.buffer);
        (0..count)
            .map(|_| Section::read_with(&mut r, block_bits, biomes, biome_bits))
            .collect()
    }
    pub fn from_sections(sections: &[Section]) -> Vec<u8> {
        let mut w = Writer::new();
        for s in sections {
            s.write(&mut w);
        }
        w.data
    }
}
/// ByteBufCodecs.byteArray(2048) per DataLayer, whose constructor refuses
/// any other length: the client indexes a layer's 2048 bytes directly.
pub struct Layers;
impl Codec<Vec<Vec<u8>>> for Layers {
    fn read(r: &mut Reader) -> Result<Vec<Vec<u8>>> {
        let n = r.count(r.remaining())?;
        let mut layers = r.vec_for(n)?;
        for _ in 0..n {
            let layer = r.byte_array(2048)?;
            if layer.len() != 2048 {
                return Err(crate::Error::new(format!(
                    "DataLayer should be 2048 bytes not: {}",
                    layer.len()
                )));
            }
            Reader::grow_charged(&mut layers, n);
            layers.push(layer);
        }
        Ok(layers)
    }
    fn write(v: &Vec<Vec<u8>>, w: &mut Writer) {
        w.varint(v.len() as i32);
        for l in v {
            w.byte_array(l);
        }
    }
}
packet!(
    /// ClientboundLightUpdatePacketData. Bit `i` of a mask is light section
    /// `minLightSection + i` (one below the lowest block section).
    LightData {
        sky_mask: Vec<u8> => BitSet,
        block_mask: Vec<u8> => BitSet,
        empty_sky_mask: Vec<u8> => BitSet,
        empty_block_mask: Vec<u8> => BitSet,
        sky: Vec<Vec<u8>> => Layers,
        block: Vec<Vec<u8>> => Layers,
    }
);
impl LightData {
    /// Per light section: the sky and block DataLayers (None = absent/unchanged,
    /// Some(zeroed) when marked empty).
    pub fn layers(&self, light_sections: usize) -> Vec<SectionLight> {
        use crate::buf::bit;
        let (mut sky, mut block) = (self.sky.iter(), self.block.iter());
        (0..light_sections)
            .map(|i| {
                let s = if bit(&self.sky_mask, i) {
                    sky.next().cloned()
                } else if bit(&self.empty_sky_mask, i) {
                    Some(vec![0; 2048])
                } else {
                    None
                };
                let b = if bit(&self.block_mask, i) {
                    block.next().cloned()
                } else if bit(&self.empty_block_mask, i) {
                    Some(vec![0; 2048])
                } else {
                    None
                };
                (s, b)
            })
            .collect()
    }
}
/// A light section's (sky, block) DataLayers.
pub type SectionLight = (Option<Vec<u8>>, Option<Vec<u8>>);
/// DataLayer.get: the nibble at (y << 8 | z << 4 | x), low nibble first.
pub fn nibble(layer: &[u8], i: usize) -> u8 {
    layer
        .get(i >> 1)
        .map_or(0, |b| if i & 1 == 0 { b & 15 } else { b >> 4 })
}

// Generated retained-allocation traversals; regenerate with protocol-retained-gen.
impl crate::retained::OwnedHeap for Strategy {
    fn owned_heap_bytes(&self) -> usize {
        match self {
            Self::Blocks => 0usize,
            Self::Biomes => 0usize,
            Self::BlockBiomes => 0usize,
        }
    }
}
impl crate::retained::OwnedHeap for Paletted {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            bits,
            palette,
            data,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(bits))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(palette))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(data))
    }
}
impl crate::retained::OwnedHeap for Section {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            non_empty,
            fluids,
            states,
            biomes,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(non_empty))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(fluids))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(states))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(biomes))
    }
}
impl crate::retained::OwnedHeap for Heightmaps {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl crate::retained::OwnedHeap for Layers {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
// End generated retained traversals.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packing_palette_indices_matches_the_run_time_width_at_every_width() {
        for bits in 1..=16u8 {
            for len in [0usize, 1, 2, 63, 64, 65, 4095, 4096] {
                let ids: Vec<u32> = (0..len)
                    .map(|i| ((i * 2654435761 + i / 7) as u32) & ((1u32 << bits) - 1))
                    .collect();
                assert_eq!(
                    pack_ids(&ids, bits),
                    pack(&ids, bits, |&id| u64::from(id)),
                    "{bits} bits, {len} entries"
                );
            }
        }
    }

    #[test]
    fn a_light_layer_is_2048_bytes_or_refused() {
        let layers = |len: usize| {
            let mut w = Writer::new();
            w.varint(1);
            w.byte_array(&vec![0x11; len]);
            Layers::read(&mut Reader::new(&w.data))
        };
        assert_eq!(layers(2048).unwrap(), [vec![0x11; 2048]]);
        assert!(layers(0).is_err());
        assert!(layers(2047).is_err());
    }

    #[test]
    fn from_values_matches_the_linear_search() {
        let mut seed = 12345u64;
        let mut next = |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as i32
        };
        for distinct in [1u64, 2, 16, 17, 200, 300, 5000] {
            let values: Vec<i32> = (0..BLOCKS).map(|_| next(distinct) * 7).collect();
            assert_eq!(
                Paletted::from_values(&values, Strategy::Blocks, 16),
                Paletted::from_values_slow(&values, Strategy::Blocks, 16)
            );
            let biomes: Vec<i32> = values[..BIOMES].to_vec();
            assert_eq!(
                Paletted::from_values(&biomes, Strategy::Biomes, 7),
                Paletted::from_values_slow(&biomes, Strategy::Biomes, 7)
            );
        }
    }

    #[test]
    fn bit_storage_matches_simple_bit_storage() {
        // 5 bits: 12 values per long, the top 4 bits of each long unused.
        let values: Vec<i32> = (0..BLOCKS as i32).map(|i| i % 20).collect();
        let p = Paletted::from_values(&values, Strategy::Blocks, 16);
        assert_eq!(p.bits, 5);
        assert_eq!(p.data.len(), 4096usize.div_ceil(12));
        for i in [0, 11, 12, 13, 4095] {
            assert_eq!(p.get(i), values[i]);
        }
    }

    #[test]
    fn palettes_follow_the_strategies() {
        let single = Paletted::from_values(&[7; BLOCKS], Strategy::Blocks, 16);
        assert_eq!(
            (single.bits, single.palette.clone(), single.data.len()),
            (0, vec![7], 0)
        );
        // Two distinct block states still use the four-bit linear palette.
        let mut two = vec![0; BLOCKS];
        two[100] = 9;
        let p = Paletted::from_values(&two, Strategy::Blocks, 16);
        assert_eq!((p.bits, p.data.len()), (4, 256));
        // Biomes with two values use one bit; more than eight use the global palette.
        let mut biomes = vec![3; BIOMES];
        biomes[5] = 4;
        assert_eq!(Paletted::from_values(&biomes, Strategy::Biomes, 7).bits, 1);
        let many: Vec<i32> = (0..BIOMES as i32).map(|i| i % 9).collect();
        let g = Paletted::from_values(&many, Strategy::Biomes, 7);
        assert!(g.palette.is_empty() && g.bits == 7);
        assert_eq!(g.get(10), 1);
        // Over 256 block states: global palette with the registry's bit width.
        let wide: Vec<i32> = (0..BLOCKS as i32).map(|i| i * 7).collect();
        let g = Paletted::from_values(&wide, Strategy::Blocks, 16);
        assert!(g.palette.is_empty() && g.bits == 16);
        assert_eq!(g.get(4095), 4095 * 7);
    }

    /// 26.4's `LevelChunkSection.write`: after the block states, a biome per block. Built by hand as
    /// `PalettedContainer.write` lays out a two-biome container (one bit, a linear palette of two ids,
    /// 4096 bits in 64 longs) followed by a second section, which must start where the first ends.
    #[test]
    fn a_26_4_section_reads_a_biome_per_block() {
        let mut wire = vec![0, 16, 0, 0]; // 16 blocks, no fluids
        wire.extend([0, 1]); // block states: one state, id 1
        wire.extend([1, 2, 5, 9]); // biomes: 1 bit, palette [5, 9]
        // Blocks y 0..8 take biome 5 (index 0), y 8..16 biome 9: bit i of word w is entry 64 w + i.
        for word in 0..64 {
            let value: u64 = if word >= 32 { u64::MAX } else { 0 };
            wire.extend(value.to_be_bytes());
        }
        wire.extend([0, 0, 0, 0, 0, 0, 0, 3]); // the next section: air, all biome 3
        let mut r = Reader::new(&wire);
        let first = Section::read(&mut r, 16, 7).unwrap();
        let second = Section::read(&mut r, 16, 7).unwrap();
        assert_eq!(r.remaining(), 0);
        assert_eq!((first.biomes.get(0), first.biomes.get(7 << 8 | 15)), (5, 5));
        assert_eq!((first.biomes.get(8 << 8), first.biomes.get(4095)), (9, 9));
        assert_eq!(second.biomes.get(4095), 3);
        // Five to eight bits keep a palette in 26.4 (a hash map), which 26.3 sent as the global one.
        let many: Vec<i32> = (0..BLOCKS as i32).map(|i| i % 20 * 3).collect();
        let p = Paletted::from_values(&many, Strategy::BlockBiomes, 7);
        assert_eq!((p.bits, p.palette.len()), (5, 20));
        let mut w = Writer::new();
        p.write(&mut w);
        assert_eq!(
            Paletted::read(&mut Reader::new(&w.data), Strategy::BlockBiomes, 7).unwrap(),
            p
        );
    }

    #[test]
    fn a_client_through_26_3_gets_each_quart_cell_s_own_block() {
        // y 0..8 desert (2), above it plains (1); x 0..4 of every layer a river (7).
        let values: Vec<i32> = (0..BLOCKS)
            .map(|i| match (i & 15, i >> 8) {
                (0..4, _) => 7,
                (_, 0..8) => 2,
                _ => 1,
            })
            .collect();
        let cells = noise_biomes_of(&Paletted::from_values(&values, Strategy::BlockBiomes, 7), 7);
        assert_eq!(cells.data.len(), storage_len(cells.bits, BIOMES));
        for q in 0..BIOMES {
            let expected = match (q & 3, q >> 4) {
                (0, _) => 7,
                (_, 0 | 1) => 2,
                _ => 1,
            };
            assert_eq!(cells.get(q), expected, "cell {q}");
        }
    }

    /// Nine biomes in a section's cells go global at the client's width (65 biomes: 7 bits, 8 longs), not the
    /// widest id's (40: 6 bits, 7 longs), or the client reads the next section from the wrong byte.
    #[test]
    fn a_global_quart_container_takes_the_client_s_width() {
        // Cell (qx, qz) of every layer holds biome [..][(qx + 4 qz) % 9]: nine biomes, the widest 40.
        let values: Vec<i32> = (0..BLOCKS)
            .map(|i| [0, 1, 2, 3, 4, 5, 6, 7, 40][((i & 15) / 4 + 4 * ((i >> 4 & 15) / 4)) % 9])
            .collect();
        let cells = noise_biomes_of(&Paletted::from_values(&values, Strategy::BlockBiomes, 7), 7);
        assert_eq!((cells.bits, cells.palette.len()), (7, 0));
        assert_eq!(cells.data.len(), 64usize.div_ceil(64 / 7));
    }

    #[test]
    fn wire_bits_wider_than_storage_are_rejected() {
        for wire in [33u8, 200] {
            let data = [wire];
            let mut r = Reader::new(&data);
            assert!(Paletted::read(&mut r, Strategy::Blocks, 16).is_err());
        }
        // 15- and 16-bit global palettes still read (1024 longs of zeroes).
        for (wire, global) in [(15u8, 15u8), (16, 16)] {
            let mut data = vec![wire];
            data.resize(1 + 1024 * 8, 0);
            let mut r = Reader::new(&data);
            let p = Paletted::read(&mut r, Strategy::Blocks, global).unwrap();
            assert_eq!(p.bits, wire);
        }
    }

    #[test]
    fn wire_size_matches_the_written_length() {
        let mut two = vec![0; BLOCKS];
        two[100] = 9;
        let wide: Vec<i32> = (0..BLOCKS as i32).map(|i| i * 7).collect();
        // Single-entry (bits 0), local-palette, and global-palette containers.
        for p in [
            Paletted::from_values(&[7; BLOCKS], Strategy::Blocks, 16),
            Paletted::from_values(&two, Strategy::Blocks, 16),
            Paletted::from_values(&wide, Strategy::Blocks, 16),
        ] {
            let mut w = Writer::new();
            p.write(&mut w);
            assert_eq!(p.wire_size(), w.data.len(), "bits={}", p.bits);
        }
    }

    #[test]
    fn a_packing_panic_leaves_no_stale_index_entries() {
        // Over 256 distinct blocks take the global palette, where a
        // `global_bits` of 65 makes the packing divide by `64 / 65 == 0`.
        let bad: Vec<i32> = (0..BLOCKS as i32).map(|i| i % 300).collect();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            Paletted::from_values(&bad, Strategy::Blocks, 65)
        }));
        assert!(panicked.is_err());
        // The next call on this thread must not treat the panicked call's
        // values as already paletted.
        let values: Vec<i32> = (0..BLOCKS as i32).map(|i| i % 300).collect();
        assert_eq!(
            Paletted::from_values(&values, Strategy::Blocks, 16),
            Paletted::from_values_slow(&values, Strategy::Blocks, 16)
        );
    }

    #[test]
    fn chunk_data_round_trips() {
        let mut states = vec![0; BLOCKS];
        for (i, s) in states.iter_mut().enumerate().take(256) {
            *s = (i % 3) as i32 + 1;
        }
        let section = Section {
            non_empty: 256,
            fluids: 0,
            states: Paletted::from_values(&states, Strategy::Blocks, 16),
            biomes: Paletted::from_values(&[2; BIOMES], Strategy::Biomes, 7),
        };
        let empty = Section {
            non_empty: 0,
            fluids: 0,
            states: Paletted::from_values(&[0; BLOCKS], Strategy::Blocks, 16),
            biomes: Paletted::from_values(&[2; BIOMES], Strategy::Biomes, 7),
        };
        let data = ChunkData {
            heightmaps: vec![(1, vec![1, 2, 3]), (4, vec![5])],
            buffer: ChunkData::from_sections(&[section.clone(), empty.clone()]),
            block_entities: vec![BlockEntityInfo {
                packed_xz: 0x3f,
                y: -60,
                kind: 2,
                tag: Tag::End,
            }],
        };
        let mut w = Writer::new();
        ChunkData::write(&data, &mut w);
        let back = ChunkData::read(&mut Reader::new(&w.data)).unwrap();
        assert_eq!(back, data);
        let sections = back.sections(2, 16, 7).unwrap();
        assert_eq!(sections, vec![section, empty]);
        assert_eq!(sections[0].states.get(4), 2);
        assert_eq!(sections[1].states.get(4), 0);
    }

    #[test]
    fn light_layers_follow_masks() {
        let mut light = LightData {
            sky_mask: vec![],
            block_mask: vec![],
            empty_sky_mask: vec![],
            empty_block_mask: vec![],
            sky: vec![vec![0xF0; 2048]],
            block: vec![],
        };
        crate::buf::set_bit(&mut light.sky_mask, 3);
        crate::buf::set_bit(&mut light.empty_block_mask, 1);
        let mut w = Writer::new();
        LightData::write(&light, &mut w);
        let back = LightData::read(&mut Reader::new(&w.data)).unwrap();
        assert_eq!(back, light);
        let layers = back.layers(26);
        assert_eq!(layers.len(), 26);
        assert_eq!(nibble(layers[3].0.as_ref().unwrap(), 1), 15);
        assert_eq!(nibble(layers[3].0.as_ref().unwrap(), 0), 0);
        assert_eq!(layers[1].1.as_deref(), Some(&[0u8; 2048][..]));
        assert!(layers[0].0.is_none() && layers[0].1.is_none());
    }

    /// `storage_get`/`storage_len` must not divide by zero or shift by
    /// 64+ for `bits > 32`. The wire path rejects them, but both are
    /// `pub` and `Paletted.bits` is `pub`, so callers can hand them
    /// 64 or 255 directly.
    #[test]
    fn storage_bits_over_32_return_zero_instead_of_panicking() {
        let data = [-1i64];
        assert_eq!(storage_get(&data, 0, 0), 0);
        assert_eq!(storage_get(&data, 33, 0), 0);
        assert_eq!(storage_get(&data, 64, 0), 0);
        assert_eq!(storage_get(&data, 255, 0), 0);
        assert_eq!(storage_len(0, 10), 0);
        assert_eq!(storage_len(33, 10), 0);
        assert_eq!(storage_len(64, 10), 0);
        assert_eq!(storage_len(255, 10), 0);
        // A valid build still round-trips.
        let values = [1u64, 2, 3];
        let packed = pack(&values, 2, |v| *v);
        assert_eq!(packed.len(), storage_len(2, values.len()));
        assert_eq!(storage_get(&packed, 2, 0), 1);
        assert_eq!(storage_get(&packed, 2, 1), 2);
        assert_eq!(storage_get(&packed, 2, 2), 3);
    }
}
