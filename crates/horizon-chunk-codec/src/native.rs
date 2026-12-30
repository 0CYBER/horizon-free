use crate::{
    Codec, NATIVE_LZ4, NATIVE_NONE, NATIVE_ZSTD, bounded, invalid, is_native_record,
    native_payload, nbt_limits, read_nbt_record,
    rest::{FLAG_DELTA, FLAG_LIT, Header, MAX_TICKS, Reader, VERSION, check_coords},
    tables::{BlockRemap, NameRemap, TableCache, TableHashes, TableResolver},
};
use horizon_client_lib::{
    biome::Biomes,
    chunk::{
        BIOME_STRATEGY, BLOCK_BIOME_STRATEGY, Chunk, Light, NibbleRows, Section, block_strategy,
    },
    save::{self, BackendChunk, BackendContext, BlockEntityCache},
};
use horizon_core::{
    nbt::{self, Tag},
    paletted::{PalettedContainer, Strategy, ceil_log2},
    position::BlockPos,
    provenance,
    ticks::{SavedTick, TickPriority, TickTypeId},
};
use horizon_world::{
    WORLD_DATA_VERSION, chunk::legacy_entities, registry::BlockRegistry,
    worldgen::blending::BlendingData,
};
use std::{
    collections::{HashMap, HashSet},
    io,
    sync::{Arc, RwLock},
};

// The high bit of a biome palette's width distinguishes 4096 block samples
// from the original 64 quart samples, including uniform (zero-bit) sections.
const BLOCK_BIOMES: u8 = 0x80;
const TAIL_FIELD: usize = 22;

/// Memory the kept remaps of one kind may take. Vanilla's block remap takes one or two MiB.
const REMAP_BUDGET: usize = 64 * 1024 * 1024;

#[derive(Default)]
struct RemapCache {
    blocks: Remaps<BlockRemap>,
    biomes: Remaps<NameRemap>,
    fluids: Remaps<NameRemap>,
}

/// Remaps by record and active table hash, under [`REMAP_BUDGET`].
struct Remaps<T> {
    kept: HashMap<(u64, u64), Arc<T>>,
    bytes: usize,
}

impl<T> Default for Remaps<T> {
    fn default() -> Self {
        Self {
            kept: HashMap::new(),
            bytes: 0,
        }
    }
}

impl<T> Remaps<T> {
    fn get(&self, key: (u64, u64)) -> Option<Arc<T>> {
        self.kept.get(&key).cloned()
    }

    /// Keeps `remap`, unless another thread was first. Past the budget the others go: they are read again when
    /// a chunk needs them.
    fn keep(&mut self, key: (u64, u64), remap: T, bytes: usize) -> Arc<T> {
        if let Some(kept) = self.get(key) {
            return kept;
        }
        if self.bytes + bytes > REMAP_BUDGET {
            self.kept.clear();
            self.bytes = 0;
        }
        let remap = Arc::new(remap);
        if bytes <= REMAP_BUDGET {
            self.bytes += bytes;
            self.kept.insert(key, Arc::clone(&remap));
        }
        remap
    }
}

/// A codec for one dimension. Each call supplies its current save context.
/// Share one codec per dimension: `encode_chunk` takes `&self`, and its block entity cache
/// (up to 64 MiB) only saves work across saves made through the same codec.
pub struct ChunkCodec {
    codec: Codec,
    tables: RwLock<TableCache>,
    block_entities: BlockEntityCache,
    resolver: Option<Arc<dyn TableResolver>>,
    remaps: RwLock<RemapCache>,
}

pub(crate) struct Decoded {
    pub chunk: Box<Chunk>,
    pub stamp: u64,
    pub mask: Vec<u8>,
    pub tables: TableHashes,
}

impl ChunkCodec {
    pub fn new(codec: Codec) -> Self {
        Self {
            codec,
            tables: RwLock::default(),
            block_entities: BlockEntityCache::default(),
            resolver: None,
            remaps: RwLock::default(),
        }
    }

    /// Create a codec that resolves historical registry maps through `resolver`
    /// when reading native records written under another block, biome, or fluid table.
    pub fn with_resolver(codec: Codec, resolver: Arc<dyn TableResolver>) -> Self {
        Self {
            codec,
            tables: RwLock::default(),
            block_entities: BlockEntityCache::default(),
            resolver: Some(resolver),
            remaps: RwLock::default(),
        }
    }

    pub(crate) fn tables(&self, context: &BackendContext<'_>) -> io::Result<TableHashes> {
        TableCache::get(&self.tables, context.registry, context.biomes)
    }

    /// The cached `(blocks, biomes, fluids)` XXH3-64 hashes for `context`.
    pub fn table_hashes(&self, context: &BackendContext<'_>) -> io::Result<[u64; 3]> {
        let tables = self.tables(context)?;
        Ok([tables.blocks.1, tables.biomes.1, tables.fluids.1])
    }

    fn resolve_blocks(
        &self,
        record_hash: u64,
        record_states: usize,
        active_hash: u64,
        registry: &BlockRegistry,
    ) -> io::Result<Arc<BlockRemap>> {
        let key = (record_hash, active_hash);
        if let Some(hit) = self.remaps.read().unwrap().blocks.get(key) {
            return Ok(hit);
        }
        let Some(resolver) = &self.resolver else {
            return Err(invalid("native record block state table mismatch"));
        };
        let Some(map) = resolver.blocks(record_hash)? else {
            return Err(invalid("native record block state table mismatch"));
        };
        if map.hash() != record_hash || map.state_count() != record_states {
            return Err(invalid("native record block state table mismatch"));
        }
        let remap = map.remap_to(registry);
        let bytes = remap.bytes();
        let mut cache = self.remaps.write().unwrap();
        Ok(cache.blocks.keep(key, remap, bytes))
    }

    fn resolve_biomes(
        &self,
        record_hash: u64,
        active_hash: u64,
        biomes: &Biomes,
    ) -> io::Result<Arc<NameRemap>> {
        let key = (record_hash, active_hash);
        if let Some(hit) = self.remaps.read().unwrap().biomes.get(key) {
            return Ok(hit);
        }
        let Some(resolver) = &self.resolver else {
            return Err(invalid("native record biome table mismatch"));
        };
        let Some(map) = resolver.biomes(record_hash)? else {
            return Err(invalid("native record biome table mismatch"));
        };
        if map.hash() != record_hash || map.is_empty() {
            return Err(invalid("native record biome table mismatch"));
        }
        let remap = map.remap_biomes(biomes)?;
        let bytes = remap.bytes();
        let mut cache = self.remaps.write().unwrap();
        Ok(cache.biomes.keep(key, remap, bytes))
    }

    fn resolve_fluids(&self, record_hash: u64, active_hash: u64) -> io::Result<Arc<NameRemap>> {
        let key = (record_hash, active_hash);
        if let Some(hit) = self.remaps.read().unwrap().fluids.get(key) {
            return Ok(hit);
        }
        let Some(resolver) = &self.resolver else {
            return Err(invalid("native record fluid table mismatch"));
        };
        let Some(map) = resolver.fluids(record_hash)? else {
            return Err(invalid("native record fluid table mismatch"));
        };
        if map.hash() != record_hash || map.is_empty() {
            return Err(invalid("native record fluid table mismatch"));
        }
        let remap = map.remap_fluids();
        let bytes = remap.bytes();
        let mut cache = self.remaps.write().unwrap();
        Ok(cache.fluids.keep(key, remap, bytes))
    }

    /// Encode a full chunk. `blending` comes from `BackendRecord::Chunk`.
    pub fn encode_chunk(
        &self,
        chunk: &Chunk,
        blending: Option<&BlendingData>,
        context: &BackendContext<'_>,
    ) -> io::Result<Vec<u8>> {
        self.encode_native(
            chunk,
            blending,
            fresh_stamp()?,
            None,
            context,
            self.tables(context)?,
        )
    }

    pub(crate) fn encode_native(
        &self,
        chunk: &Chunk,
        blending: Option<&BlendingData>,
        stamp: u64,
        mask: Option<&[u8]>,
        context: &BackendContext<'_>,
        tables: TableHashes,
    ) -> io::Result<Vec<u8>> {
        context
            .biomes
            .ensure_saveable()
            .map_err(|err| invalid(err.to_string()))?;
        check_layout(context, chunk.min_y() >> 4, chunk.sections.len())?;
        check_coords(chunk.x, chunk.z)?;
        let first =
            i16::try_from(chunk.min_y() >> 4).map_err(|_| invalid("section Y out of range"))?;
        let count = u8::try_from(chunk.sections.len()).map_err(|_| invalid("too many sections"))?;
        let states =
            u32::try_from(context.registry.len()).map_err(|_| invalid("too many block states"))?;
        let flags = (u8::from(chunk.lit) * FLAG_LIT) | (u8::from(mask.is_some()) * FLAG_DELTA);
        let mut payload = vec![VERSION, flags];
        payload.extend(chunk.x.to_le_bytes());
        payload.extend(chunk.z.to_le_bytes());
        payload.extend(states.to_le_bytes());
        payload.extend(stamp.to_le_bytes());
        payload.extend(0u32.to_le_bytes());
        payload.extend(first.to_le_bytes());
        payload.push(count);
        for hash in [tables.blocks.1, tables.biomes.1, tables.fluids.1] {
            payload.extend(hash.to_le_bytes());
        }
        if let Some(mask) = mask {
            payload.extend_from_slice(mask);
        }
        for (index, section) in chunk.sections.iter().enumerate() {
            if mask.is_some_and(|mask| !section_bit(mask, index)) {
                continue;
            }
            put_container(
                &mut payload,
                &section.blocks,
                block_strategy(),
                context.registry.len(),
            )?;
            put_container(
                &mut payload,
                &section.biomes,
                BIOME_STRATEGY,
                tables.biomes.0,
            )?;
            if chunk.lit {
                put_light(&mut payload, &section.light)?;
            }
        }
        let tail = (payload.len() as u32).to_le_bytes();
        payload[TAIL_FIELD..TAIL_FIELD + 4].copy_from_slice(&tail);
        let extras = chunk.saved.as_deref();
        put_ticks(
            &mut payload,
            extras.map_or(&[], |extras| &extras.block_ticks),
            tables.blocks.0,
            false,
        )?;
        put_ticks(
            &mut payload,
            extras.map_or(&[], |extras| &extras.fluid_ticks),
            tables.fluids.0,
            true,
        )?;
        let tag = if provenance::in_disk_codec() {
            save::encode_rest_saved(
                chunk,
                context.registry,
                context.biomes,
                context.tables,
                context.shape,
                blending,
            )
        } else {
            self.block_entities
                .encode_rest_saved(chunk, context, blending)
        };
        let bytes = nbt::write_named(&tag, nbt_limits()).map_err(|err| invalid(err.to_string()))?;
        payload.extend((bytes.len() as u32).to_le_bytes());
        payload.extend(bytes);
        bounded(&payload)?;
        let format = match self.codec {
            Codec::None => NATIVE_NONE,
            Codec::Lz4 => NATIVE_LZ4,
            Codec::Zstd { .. } => NATIVE_ZSTD,
        };
        self.codec.frame(format, &payload)
    }

    /// Reads every compressor regardless of the codec selected for writing.
    /// NBT records are returned as tags for SaveDir to upgrade and dispatch.
    pub fn decode_chunk(
        &self,
        record: &[u8],
        context: &BackendContext<'_>,
    ) -> io::Result<BackendChunk> {
        if !is_native_record(record) {
            return Ok(BackendChunk::Tag(read_nbt_record(record)?));
        }
        self.decode_with_delta(record, None, context)
            .map(BackendChunk::Chunk)
    }

    /// Read a native base and its optional cumulative delta without tracking the load.
    pub fn decode_with_delta(
        &self,
        base: &[u8],
        delta: Option<&[u8]>,
        context: &BackendContext<'_>,
    ) -> io::Result<Box<Chunk>> {
        self.decode_native(base, delta, context)
            .map(|decoded| decoded.chunk)
    }

    /// Decode for conversion, refusing block entities that change under this save context.
    pub fn decode_with_delta_strict(
        &self,
        base: &[u8],
        delta: Option<&[u8]>,
        context: &BackendContext<'_>,
    ) -> io::Result<Box<Chunk>> {
        self.decode_native_inner(base, delta, context, true)
            .map(|decoded| decoded.chunk)
    }

    pub(crate) fn decode_native(
        &self,
        base: &[u8],
        delta: Option<&[u8]>,
        context: &BackendContext<'_>,
    ) -> io::Result<Decoded> {
        self.decode_native_inner(base, delta, context, false)
    }

    fn decode_native_inner(
        &self,
        base: &[u8],
        delta: Option<&[u8]>,
        context: &BackendContext<'_>,
        strict: bool,
    ) -> io::Result<Decoded> {
        let base = native_payload(base)?;
        let (header, sections, tail) = Header::split(&base)?;
        header.require_base()?;
        check_layout(context, header.first, header.count)?;
        let tables = self.tables(context)?;
        let block_remap =
            if header.states != context.registry.len() || header.hashes[0] != tables.blocks.1 {
                Some(self.resolve_blocks(
                    header.hashes[0],
                    header.states,
                    tables.blocks.1,
                    context.registry,
                )?)
            } else {
                None
            };
        let biome_remap = if header.hashes[1] != tables.biomes.1 {
            Some(self.resolve_biomes(header.hashes[1], tables.biomes.1, context.biomes)?)
        } else {
            None
        };
        let fluid_remap = if header.hashes[2] != tables.fluids.1 {
            Some(self.resolve_fluids(header.hashes[2], tables.fluids.1)?)
        } else {
            None
        };
        let remapped = block_remap.is_some() || biome_remap.is_some() || fluid_remap.is_some();
        let target_blocks = block_strategy();
        let source_blocks = if block_remap.is_some() {
            block_strategy_for(header.states)
        } else {
            target_blocks
        };
        let biome_count = biome_remap
            .as_deref()
            .map_or(tables.biomes.0, NameRemap::old_count);
        let mut chunk = Box::new(Chunk::with_layout(
            header.x,
            header.z,
            context.shape.column(),
        ));
        read_sections(&header, sections, &mut chunk, source_blocks, biome_count)?;
        let delta = delta.map(native_payload).transpose()?;
        let mut mask = vec![0; header.count.div_ceil(8)];
        let mut tail = if let Some(payload) = delta.as_deref() {
            let (overlay, sections, delta_tail) = Header::split(payload)?;
            if let Some(bits) = overlay.mask_for(&header)? {
                read_sections(&overlay, sections, &mut chunk, source_blocks, biome_count)?;
                mask.copy_from_slice(bits);
                delta_tail
            } else {
                tail
            }
        } else {
            tail
        };
        // Remap only the effective sections after any matching delta has replaced
        // superseded base sections, so removed states overwritten by the delta do
        // not falsely fail the read.
        if block_remap.is_some() || biome_remap.is_some() {
            remap_sections(
                &mut chunk,
                target_blocks,
                block_remap.as_deref(),
                biome_remap.as_deref(),
            )?;
        }
        // SavedTick.filterTickListForChunk drops ticks outside the chunk; a
        // strict (conversion) read refuses them, as the strict Anvil decode does.
        let in_chunk =
            |tick: &SavedTick| (tick.pos.x >> 4, tick.pos.z >> 4) == (header.x, header.z);
        let block_tick_count = block_remap
            .as_deref()
            .map_or(tables.blocks.0, BlockRemap::old_block_count);
        let fluid_tick_count = fluid_remap
            .as_deref()
            .map_or(tables.fluids.0, NameRemap::old_count);
        let mut block_ticks = tail.ticks(block_tick_count, false)?;
        let mut fluid_ticks = tail.ticks(fluid_tick_count, true)?;
        if strict && !block_ticks.iter().chain(&fluid_ticks).all(in_chunk) {
            return Err(invalid("native tick outside its chunk"));
        }
        block_ticks.retain(in_chunk);
        fluid_ticks.retain(in_chunk);
        if let Some(remap) = block_remap.as_deref() {
            remap_ticks(&mut block_ticks, |id| remap.map_block_tick(id))?;
        }
        if let Some(remap) = fluid_remap.as_deref() {
            remap_ticks(&mut fluid_ticks, |id| remap.map_fluid_tick(id))?;
        }
        let rest = tail.nbt()?;
        if rest.tag.get("DataVersion") != Some(&Tag::Int(WORLD_DATA_VERSION)) {
            return Err(invalid("native chunk Minecraft data version mismatch"));
        }
        if rest.tag.get("xPos") != Some(&Tag::Int(header.x))
            || rest.tag.get("zPos") != Some(&Tag::Int(header.z))
            || rest.tag.get("yPos") != Some(&Tag::Int(context.shape.min_section()))
        {
            return Err(invalid("native rest NBT disagrees with the chunk position"));
        }
        let status = rest.tag.get("status").or_else(|| rest.tag.get("Status"));
        if strict && status.is_some_and(|tag| !matches!(tag, Tag::String(_))) {
            return Err(invalid("native rest NBT Status must be a string"));
        }
        if save::text(status).is_some_and(|s| s != "minecraft:full" && s != "full") {
            return Err(invalid("native rest NBT is not a full chunk"));
        }
        if strict {
            if rest.tag.get("LastUpdate").is_some_and(|value| {
                !matches!(
                    value,
                    Tag::Byte(_) | Tag::Short(_) | Tag::Int(_) | Tag::Long(_)
                )
            }) {
                return Err(invalid("invalid LastUpdate"));
            }
            if rest
                .tag
                .get("entities")
                .is_some_and(|entities| !matches!(entities, Tag::List(list) if list.is_empty()))
            {
                return Err(invalid(
                    "legacy inline entities must be moved by the world upgrader before conversion",
                ));
            }
            save::decode_rest_strict(&rest, &mut chunk, context)
                .map_err(|error| invalid(error.to_string()))?;
        } else {
            save::decode_rest(&rest, &mut chunk, context.registry, context.tables);
        }
        if let Some(extras) = chunk.saved.as_mut().and_then(Arc::get_mut) {
            extras.block_ticks = block_ticks;
            extras.fluid_ticks = fluid_ticks;
        }
        chunk.entities = legacy_entities(&rest.tag);
        chunk.lit = header.lit;
        chunk.light_loaded = header.lit;
        Ok(Decoded {
            chunk,
            // A remapped chunk must not seed a delta baseline against an old-registry base.
            stamp: if remapped { 0 } else { header.stamp },
            mask,
            tables,
        })
    }
}

fn remap_ticks(
    ticks: &mut [SavedTick],
    mut map: impl FnMut(u32) -> io::Result<u32>,
) -> io::Result<()> {
    for tick in ticks {
        tick.kind = TickTypeId(map(tick.kind.0)?);
    }
    Ok(())
}

fn block_strategy_for(states: usize) -> Strategy {
    Strategy::blocks(ceil_log2(states).max(16))
}

fn remap_container(
    container: &PalettedContainer,
    target: Strategy,
    mut map: impl FnMut(u32) -> io::Result<u32>,
) -> io::Result<PalettedContainer> {
    if let Some(palette) = container.palette() {
        // A four-bit palette is small enough to scan. For larger lists use the set
        // only for membership: the stored indices still refer to the original order.
        let mut seen = (palette.len() > 16).then(|| HashSet::with_capacity(palette.len()));
        let mut remapped = Vec::with_capacity(palette.len());
        for &old_id in palette {
            let Ok(new_id) = map(old_id) else {
                // A missing ID may be a stale unused slot left by set().
                break;
            };
            let duplicate = match &mut seen {
                Some(ids) => !ids.insert(new_id),
                None => remapped.contains(&new_id),
            };
            if duplicate {
                break;
            }
            remapped.push(new_id);
        }
        if remapped.len() == palette.len() {
            return PalettedContainer::from_wire(
                target,
                container.bits(),
                remapped,
                container.words_cow().into_owned(),
            )
            .map_err(|err| invalid(format!("remapped native palette invalid: {err:?}")));
        }
        // Rebuild collisions in first live cell order and fail only on live missing IDs.
    } else if !container.is_global() {
        return Ok(PalettedContainer::new(target, map(container.get(0))?));
    }
    let values = (0..container.strategy().entries())
        .map(|index| map(container.get(index)))
        .collect::<io::Result<Vec<_>>>()?;
    Ok(PalettedContainer::from_values(target, &values))
}

fn read_sections(
    header: &Header<'_>,
    mut reader: Reader<'_>,
    chunk: &mut Chunk,
    block_strat: Strategy,
    biome_count: usize,
) -> io::Result<()> {
    for (index, section) in chunk.sections.iter_mut().enumerate() {
        if header.mask.is_some_and(|mask| !section_bit(mask, index)) {
            continue;
        }
        let blocks = reader.container(block_strat, header.states)?;
        let biomes = reader.container(BIOME_STRATEGY, biome_count)?;
        let light = if header.lit {
            reader.light()?
        } else {
            section.light.clone()
        };
        *section = Arc::new(Section {
            blocks,
            biomes,
            light,
        });
    }
    if !reader.0.is_empty() {
        return Err(invalid("trailing bytes after native sections"));
    }
    Ok(())
}

fn remap_sections(
    chunk: &mut Chunk,
    target_blocks: Strategy,
    block_remap: Option<&BlockRemap>,
    biome_remap: Option<&NameRemap>,
) -> io::Result<()> {
    for section in &mut chunk.sections {
        let section = Arc::make_mut(section);
        if let Some(remap) = block_remap {
            section.blocks =
                remap_container(&section.blocks, target_blocks, |id| remap.map_state(id))?;
        }
        if let Some(remap) = biome_remap {
            section.biomes = remap_container(&section.biomes, section.biomes.strategy(), |id| {
                remap.map_biome(id)
            })?;
        }
    }
    Ok(())
}

fn check_layout(context: &BackendContext<'_>, first: i32, count: usize) -> io::Result<()> {
    let column = context.shape.column();
    if count == 0 || first != column.min_y() >> 4 || count != column.sections() {
        return Err(invalid(
            "native record does not match dimension section layout",
        ));
    }
    Ok(())
}
pub(crate) fn fresh_stamp() -> io::Result<u64> {
    let mut random = [0; 8];
    loop {
        getrandom::fill(&mut random).map_err(|err| io::Error::other(err.to_string()))?;
        let stamp = u64::from_le_bytes(random);
        if stamp != 0 {
            return Ok(stamp);
        }
    }
}

pub(crate) fn section_bit(mask: &[u8], index: usize) -> bool {
    mask[index / 8] & (1 << (index % 8)) != 0
}

pub(crate) fn put_varint(out: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn check_ids(container: &PalettedContainer, ids: usize) -> io::Result<()> {
    let valid = |id| (id as usize) < ids;
    let ok = match container.palette() {
        Some(palette) => palette.iter().copied().all(valid),
        None if !container.is_global() => valid(container.get(0)),
        None => (0..container.strategy().entries()).all(|index| valid(container.get(index))),
    };
    if !ok {
        return Err(invalid("section palette ID outside active table"));
    }
    Ok(())
}

fn put_container(
    out: &mut Vec<u8>,
    container: &PalettedContainer,
    strategy: Strategy,
    ids: usize,
) -> io::Result<()> {
    let block_biomes = strategy == BIOME_STRATEGY && container.strategy() == BLOCK_BIOME_STRATEGY;
    if !block_biomes && container.strategy() != strategy {
        return Err(invalid("unexpected section palette strategy"));
    }
    let rebuilt;
    let container = if strategy == BIOME_STRATEGY
        && container
            .palette()
            .is_some_and(|palette| palette.iter().any(|&id| id as usize >= ids))
    {
        let strategy = container.strategy();
        let values: Vec<_> = (0..strategy.entries()).map(|i| container.get(i)).collect();
        rebuilt = PalettedContainer::from_values(strategy, &values);
        &rebuilt
    } else {
        container
    };
    check_ids(container, ids)?;
    let (bits, palette, words) = container.to_wire();
    out.push(if block_biomes {
        bits | BLOCK_BIOMES
    } else {
        bits
    });
    put_varint(out, palette.len() as u32);
    for id in palette {
        put_varint(out, id);
    }
    put_varint(out, words.len() as u32);
    for word in words.iter() {
        out.extend(word.to_le_bytes());
    }
    Ok(())
}

fn nibble(value: u8) -> io::Result<u8> {
    if value > 15 {
        return Err(invalid("native light constant outside nibble range"));
    }
    Ok(value)
}

fn put_light(out: &mut Vec<u8>, light: &Light) -> io::Result<()> {
    match light {
        Light::Uniform(value) => out.extend([0, *value]),
        Light::Sky(rows, block) => {
            out.push(1);
            rows.extend_layer(out);
            out.push(nibble(*block)?);
        }
        Light::Block(rows, sky) => {
            out.push(2);
            rows.extend_layer(out);
            out.push(nibble(*sky)?);
        }
        Light::Full(_) => {
            out.push(3);
            out.extend_from_slice(light.to_array().as_slice());
        }
    }
    Ok(())
}

fn check_tick(id: u32, ids: usize, fluid: bool) -> io::Result<()> {
    if id as usize >= ids || (fluid && id == 0) {
        return Err(invalid("saved tick ID outside active table"));
    }
    Ok(())
}

fn put_ticks(out: &mut Vec<u8>, ticks: &[SavedTick], ids: usize, fluid: bool) -> io::Result<()> {
    if ticks.len() > MAX_TICKS {
        return Err(invalid("too many saved ticks"));
    }
    put_varint(out, ticks.len() as u32);
    for tick in ticks {
        check_tick(tick.kind.0, ids, fluid)?;
        put_varint(out, tick.kind.0);
        for value in [tick.pos.x, tick.pos.y, tick.pos.z, tick.delay] {
            out.extend(value.to_le_bytes());
        }
        out.push(tick.priority as i8 as u8);
    }
    Ok(())
}

impl<'a> Reader<'a> {
    fn container(&mut self, strategy: Strategy, ids: usize) -> io::Result<PalettedContainer> {
        let bits = self.byte()?;
        let (strategy, bits) = if strategy == BIOME_STRATEGY && bits & BLOCK_BIOMES != 0 {
            (BLOCK_BIOME_STRATEGY, bits & !BLOCK_BIOMES)
        } else {
            (strategy, bits)
        };
        let count = self.varint()? as usize;
        if count > strategy.entries()
            || count > self.0.len()
            || (!strategy.wire_has_palette(bits) && count != 0)
        {
            return Err(invalid("invalid native palette length"));
        }
        let palette = (0..count)
            .map(|_| self.varint())
            .collect::<io::Result<Vec<_>>>()?;
        let words = self.varint()? as usize;
        if words > strategy.entries() {
            return Err(invalid("invalid native palette word count"));
        }
        let words = self
            .take(words * 8)?
            .as_chunks::<8>()
            .0
            .iter()
            .copied()
            .map(u64::from_le_bytes)
            .collect();
        let container = PalettedContainer::from_wire(strategy, bits, palette, words)
            .map_err(|err| invalid(format!("invalid native palette: {err:?}")))?;
        if container.bits() != bits {
            return Err(invalid("invalid native palette bit width"));
        }
        check_ids(&container, ids)?;
        Ok(container)
    }

    fn light(&mut self) -> io::Result<Light> {
        Ok(match self.byte()? {
            0 => Light::Uniform(self.byte()?),
            1 => Light::Sky(
                NibbleRows::from_layer(&self.array()?),
                nibble(self.byte()?)?,
            ),
            2 => Light::Block(
                NibbleRows::from_layer(&self.array()?),
                nibble(self.byte()?)?,
            ),
            3 => Light::full(&self.array()?),
            _ => return Err(invalid("unknown native light tag")),
        })
    }

    fn ticks(&mut self, ids: usize, fluid: bool) -> io::Result<Vec<SavedTick>> {
        let count = self.tick_count()?;
        let mut ticks = Vec::with_capacity(count);
        for _ in 0..count {
            let id = self.varint()?;
            check_tick(id, ids, fluid)?;
            let pos = BlockPos {
                x: i32::from_le_bytes(self.array()?),
                y: i32::from_le_bytes(self.array()?),
                z: i32::from_le_bytes(self.array()?),
            };
            let delay = i32::from_le_bytes(self.array()?);
            let priority = self.byte()? as i8;
            if !(-3..=3).contains(&priority) {
                return Err(invalid("invalid native tick priority"));
            }
            ticks.push(SavedTick {
                kind: TickTypeId(id),
                pos,
                delay,
                priority: TickPriority::by_value(i32::from(priority)),
            });
        }
        Ok(ticks)
    }
}

#[cfg(test)]
mod remap_tests {
    use super::*;

    #[test]
    fn remap_leaves_shared_section_and_unmapped_biomes_intact() {
        let (source, _) = BlockRegistry::from_facts_json_bytes(
            br#"{"states":[
                ["minecraft:air",true,false,"",{"id":"minecraft:air"}],
                ["minecraft:chest",false,false,"",{"id":"minecraft:chest"}]
            ],"defaults":{"minecraft:air":0,"minecraft:chest":1}}"#,
        )
        .unwrap();
        let bytes = crate::BlockMap::encode(&source).2;
        let remap = crate::BlockMap::decode(&bytes)
            .unwrap()
            .remap_to(crate::tests::context().registry);
        let mut chunk = Chunk::empty(0, 0);
        let section = Arc::make_mut(&mut chunk.sections[0]);
        section.blocks.set(0, 1);
        section.biomes.set(1, 7);
        let shared = Arc::clone(&chunk.sections[0]);
        chunk.sections[1] = Arc::new((*shared).clone());

        remap_sections(&mut chunk, block_strategy(), Some(&remap), None).unwrap();
        assert_eq!(shared.blocks.get(0), 1);
        for section in &chunk.sections[..2] {
            assert_eq!(section.blocks.get(0), 2);
            assert!(section.biomes.same_storage(&shared.biomes));
        }
    }

    #[test]
    fn invalid_index_is_rejected_before_remapping_duplicate_ids() {
        // Two identical biome slots. The first two indices are 2 and 3.
        let mut bytes = vec![2, 2, 0, 0, 2];
        bytes.extend_from_slice(&14_u64.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        let err = Reader(&bytes).container(BIOME_STRATEGY, 1).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            err.to_string(),
            "invalid native palette: BadIndex { index: 2, palette: 2 }"
        );
    }

    #[test]
    fn large_remapped_palette_keeps_wire_order_until_ids_collide() {
        let strategy = Strategy::blocks(16);
        // The first three cells select slots 16, 1, 0. The rest select slot 0.
        let mut words = vec![0; 4096_usize.div_ceil(12)];
        words[0] = 16 | (1 << 5);
        let source =
            PalettedContainer::from_wire(strategy, 5, (0..17).collect(), words.clone()).unwrap();
        let distinct = remap_container(&source, strategy, |id| Ok(100 - id)).unwrap();
        let (bits, palette, stored) = distinct.to_wire();
        assert_eq!(bits, 5);
        assert_eq!(palette, (84..=100).rev().collect::<Vec<_>>());
        assert_eq!(&*stored, words);

        let merged =
            remap_container(&source, strategy, |id| Ok(if id == 16 { 1 } else { id })).unwrap();
        let (bits, palette, stored) = merged.to_wire();
        assert_eq!(bits, 4);
        assert_eq!(palette, [1, 0]);
        assert_eq!(stored[0], 0x1111_1111_1111_1100);
        assert!(
            stored[1..]
                .iter()
                .all(|&word| word == 0x1111_1111_1111_1111)
        );
    }

    #[test]
    fn kept_remaps_stay_under_their_budget() {
        let mut remaps = Remaps::default();
        let half = REMAP_BUDGET / 2;
        remaps.keep((1, 0), 'a', half);
        remaps.keep((2, 0), 'b', half);
        assert_eq!(*remaps.keep((1, 0), 'x', half), 'a');
        assert_eq!((remaps.kept.len(), remaps.bytes), (2, 2 * half));
        remaps.keep((3, 0), 'c', 1);
        assert_eq!((remaps.kept.len(), remaps.bytes), (1, 1));
        assert_eq!(*remaps.keep((4, 0), 'd', REMAP_BUDGET + 1), 'd');
        assert_eq!((remaps.kept.len(), remaps.bytes), (0, 0));
    }
}
