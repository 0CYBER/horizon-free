//! Saved section palettes and storage-level chunk access. Changes here do not
//! run block behavior, lighting, heightmaps, neighbor updates or scheduled ticks.
pub use crate::block_state_properties::BlockProperties;
use horizon_core::{
    position::{BlockPos, ChunkPos},
    storage::PackedStorage,
    ticks::{ChunkTicks, SavedTick, TickTypeId},
};
use std::collections::HashMap;
use std::io;
use {
    crate::{
        WORLD_DATA_VERSION,
        compression::invalid,
        registry::{BlockRegistry, BlockStateId},
        tick_data,
        tick_data::TickKind,
    },
    horizon_core::nbt::{Compound, JavaString, NamedTag, Tag},
};

fn key(value: &str) -> JavaString {
    JavaString::from(value)
}
fn bits_for_palette(len: usize, min: u8) -> u8 {
    if len <= 1 {
        0
    } else {
        ((usize::BITS - (len - 1).leading_zeros()) as u8).max(min)
    }
}

/// Copies every compound entry except `"palette"` and `"data"`, avoiding a
/// full clone of the palette list and packed long array in the common case.
fn extra_fields(
    map: &Compound,
    palette_key: &JavaString,
    data_key: &JavaString,
    has_data: bool,
) -> Compound {
    let known = if has_data { 2 } else { 1 };
    if map.len() <= known {
        return Compound::new();
    }
    let mut extra = Compound::new();
    for (k, v) in map {
        if k != palette_key && k != data_key {
            extra.insert(k.clone(), v.clone());
        }
    }
    extra
}

/// `BlockEntity.getPosFromTag(chunk, tag)`: a saved block entity's `x`, `y`,
/// `z`, moved into `chunk` when the tag names another chunk. Vanilla warns
/// about such a save and keeps only the low four bits of each coordinate, so
/// the entity stays in the chunk that held it instead of landing in one that
/// never did.
pub fn block_entity_pos(pos: (i32, i32, i32), chunk: [i32; 2]) -> (i32, i32, i32) {
    let (x, y, z) = pos;
    if (x >> 4, z >> 4) == (chunk[0], chunk[1]) {
        return pos;
    }
    log::warn!(
        "Block entity at {x} {y} {z} found in a wrong chunk, expected position from chunk {chunk:?}"
    );
    (chunk[0] * 16 + (x & 15), y, chunk[1] * 16 + (z & 15))
}

#[derive(Clone, Debug)]
pub struct PalettedContainer {
    palette: Vec<Tag>,
    // Only loaded input can contain equal tags in multiple slots. Remember the
    // first slot of each such tag without changing the stored ids or bit width.
    // New slots appended by `set` are already unique and need no entry here.
    aliases: Option<Box<[u32]>>,
    storage: Option<PackedStorage>,
    entries: usize,
    min_bits: u8,
    extra: Compound,
}
impl PalettedContainer {
    pub fn uniform(value: Tag, entries: usize, min_bits: u8) -> io::Result<Self> {
        if entries == 0 || !(1..=32).contains(&min_bits) {
            return Err(invalid("invalid palette dimensions"));
        }
        if matches!(value, Tag::End) {
            return Err(invalid("End cannot be a palette entry"));
        }
        Ok(Self {
            palette: vec![value],
            aliases: None,
            storage: None,
            entries,
            min_bits,
            extra: Compound::new(),
        })
    }

    pub fn from_nbt(tag: &Tag, entries: usize, min_bits: u8) -> io::Result<Self> {
        let Tag::Compound(map) = tag else {
            return Err(invalid("palette container is not a compound"));
        };
        let palette_key = key("palette");
        let Some(Tag::List(palette)) = map.get(&palette_key) else {
            return Err(invalid("missing palette list"));
        };
        if palette.is_empty() {
            return Err(invalid("empty palette"));
        }
        if entries == 0 || !(1..=32).contains(&min_bits) {
            return Err(invalid("invalid palette dimensions"));
        }
        if palette.len() > i32::MAX as usize || palette.iter().any(|t| matches!(t, Tag::End)) {
            return Err(invalid("invalid palette"));
        }
        let bits = bits_for_palette(palette.len(), min_bits);
        let data_key = key("data");
        let storage = if bits > 0 {
            let Some(Tag::LongArray(words)) = map.get(&data_key) else {
                return Err(invalid("nonuniform palette is missing data"));
            };
            let storage =
                PackedStorage::from_words(bits, entries, words.iter().map(|&w| w as u64).collect())
                    .map_err(|e| invalid(e.to_string()))?;
            let palette_len = palette.len();
            if entries <= 4096 {
                let mut indices = [0u32; 4096];
                storage.unpack_into(&mut indices[..entries]);
                if indices[..entries]
                    .iter()
                    .any(|&id| id as usize >= palette_len)
                {
                    return Err(invalid("palette index outside palette"));
                }
            } else if storage
                .unpack()
                .into_iter()
                .any(|id| id as usize >= palette_len)
            {
                return Err(invalid("palette index outside palette"));
            }
            Some(storage)
        } else {
            None
        };
        Ok(Self {
            palette: palette.clone(),
            aliases: if bits > 0 {
                duplicate_palette_slots(palette)
            } else {
                None
            },
            storage,
            entries,
            min_bits,
            extra: extra_fields(map, &palette_key, &data_key, bits > 0),
        })
    }

    pub fn bits(&self) -> u8 {
        self.storage.as_ref().map_or(0, PackedStorage::bits)
    }
    pub fn palette_len(&self) -> usize {
        self.palette.len()
    }
    pub fn get(&self, index: usize) -> io::Result<&Tag> {
        if index >= self.entries {
            return Err(invalid("section index out of bounds"));
        }
        let palette_index = self.storage.as_ref().map_or(0, |s| s.get(index).unwrap()) as usize;
        Ok(&self.palette[palette_index])
    }

    pub fn set(&mut self, index: usize, value: Tag) -> io::Result<Tag> {
        if index >= self.entries {
            return Err(invalid("section index out of bounds"));
        }
        if matches!(value, Tag::End) {
            return Err(invalid("End cannot be a palette entry"));
        }
        // The slot the cell holds now, without cloning its tag: the old tag
        // is only materialized when the value actually changes.
        let current = self
            .storage
            .as_ref()
            .map_or(0, |s| s.get(index).unwrap() as usize);
        let id = if let Some(id) = self.palette.iter().position(|v| *v == value) {
            if id == current {
                // The cell already holds this value: the tag moved in is
                // itself the previous value, so hand it back instead of
                // cloning the palette slot's copy.
                return Ok(value);
            }
            id
        } else {
            if self.palette.len() >= i32::MAX as usize {
                return Err(invalid("palette too large"));
            }
            let next_bits = bits_for_palette(self.palette.len() + 1, self.min_bits);
            if next_bits != self.bits() {
                let next = if let Some(previous) = &self.storage {
                    Self::widen_storage(previous, self.entries, next_bits)?
                } else {
                    PackedStorage::new(next_bits, self.entries)
                        .map_err(|e| invalid(e.to_string()))?
                };
                self.storage = Some(next);
            }
            // The pushed value is the one just compared against every slot,
            // so its id is known without moving it into the palette yet.
            let id = self.palette.len();
            self.palette.push(value);
            id
        };
        let old = self.palette[current].clone();
        if let Some(storage) = &mut self.storage {
            storage
                .set(index, id as u32)
                .map_err(|e| invalid(e.to_string()))?;
        }
        Ok(old)
    }

    // Keep the 16 KiB scratch buffer off the common single-entry `set` stack frame.
    #[inline(never)]
    fn widen_storage(
        previous: &PackedStorage,
        entries: usize,
        next_bits: u8,
    ) -> io::Result<PackedStorage> {
        let mut stack = [0u32; 4096];
        let heap;
        let ids: &[u32] = if entries <= stack.len() {
            let slice = &mut stack[..entries];
            previous.unpack_into(slice);
            slice
        } else {
            heap = previous.unpack();
            &heap
        };
        PackedStorage::pack_from(next_bits, ids).map_err(|e| invalid(e.to_string()))
    }

    /// Maps unpacked cell indices into a minimal first-use palette, hashing each
    /// distinct palette slot at most once rather than once per cell. When
    /// `dedup` is false the source slots are already pairwise distinct (the
    /// container records duplicate slots in `aliases`, and `set` never pushes
    /// a tag equal to an existing slot), so first use alone decides the new
    /// order and no tag is hashed.
    fn remap_first_use<'a>(
        palette_src: &'a [Tag],
        indices: &mut [u32],
        dedup: bool,
    ) -> Vec<&'a Tag> {
        let mut palette: Vec<&'a Tag> = Vec::with_capacity(palette_src.len());
        let mut old_to_new = vec![u32::MAX; palette_src.len()];
        if dedup {
            let mut seen: HashMap<&'a Tag, u32> = HashMap::with_capacity(palette_src.len());
            for id in indices.iter_mut() {
                let old = *id as usize;
                let mapped = old_to_new[old];
                if mapped != u32::MAX {
                    *id = mapped;
                } else {
                    let value = &palette_src[old];
                    let new_id = *seen.entry(value).or_insert_with(|| {
                        palette.push(value);
                        palette.len() as u32 - 1
                    });
                    old_to_new[old] = new_id;
                    *id = new_id;
                }
            }
        } else {
            for id in indices.iter_mut() {
                let old = *id as usize;
                let mapped = old_to_new[old];
                if mapped != u32::MAX {
                    *id = mapped;
                } else {
                    let new_id = palette.len() as u32;
                    old_to_new[old] = new_id;
                    palette.push(&palette_src[old]);
                    *id = new_id;
                }
            }
        }
        palette
    }

    /// Scans packed 4-bit words in entry order to determine the first-use palette permutation,
    /// stopping early as soon as all `palette_len` slots have been observed.
    fn first_use_order_u4(
        words: &[u64],
        entries: usize,
        palette_len: usize,
    ) -> ([u8; 16], [usize; 16], usize, bool) {
        let mut old_to_new = [u8::MAX; 16];
        let mut new_order = [0usize; 16];
        let mut new_len = 0usize;
        let mut identity = true;
        let mut remaining = entries;
        'outer: for &word in words {
            let count = remaining.min(16);
            let mut w = word;
            for _ in 0..count {
                let old = (w & 0xF) as usize;
                w >>= 4;
                if old_to_new[old] == u8::MAX {
                    old_to_new[old] = new_len as u8;
                    new_order[new_len] = old;
                    if new_len != old {
                        identity = false;
                    }
                    new_len += 1;
                    if new_len == palette_len {
                        break 'outer;
                    }
                }
            }
            remaining -= count;
            if remaining == 0 {
                break;
            }
        }
        let mut remap16 = [0u8; 16];
        for i in 0..16 {
            if old_to_new[i] != u8::MAX {
                remap16[i] = old_to_new[i];
            }
        }
        (remap16, new_order, new_len, identity)
    }

    /// Packs cell ids into storage words in bulk: entries never split across
    /// words and the tail word's unused bits stay zero, exactly as a
    /// zero-initialised [`PackedStorage`] written entry by entry produces.
    fn pack_words(ids: &[u32], bits: u8) -> Vec<u64> {
        PackedStorage::pack_words(bits, ids).expect("palette bit width must be in 1..=32")
    }

    /// Rebuild a minimal palette in first-use order, preserving every entry.
    pub fn compact(&mut self) -> io::Result<()> {
        let Some(storage) = &self.storage else {
            self.palette.truncate(1);
            return Ok(());
        };
        if storage.bits() == 4 && self.palette.len() <= 16 && self.aliases.is_none() {
            let (remap16, new_order, new_len, identity) =
                Self::first_use_order_u4(storage.words(), self.entries, self.palette.len());
            let bits = bits_for_palette(new_len, self.min_bits);
            if new_len == self.palette.len() && bits == 4 && identity {
                return Ok(());
            }
            if bits == 0 {
                let only = self.palette[new_order[0]].clone();
                self.palette = vec![only];
                self.storage = None;
                return Ok(());
            }
            if bits == 4 {
                let new_palette = new_order[..new_len]
                    .iter()
                    .map(|&old| self.palette[old].clone())
                    .collect();
                self.storage.as_mut().unwrap().remap_u4_in_place(&remap16);
                self.palette = new_palette;
                return Ok(());
            }
        }
        let mut stack = [0u32; 4096];
        let mut heap;
        let indices: &mut [u32] = if self.entries <= stack.len() {
            let slice = &mut stack[..self.entries];
            storage.unpack_into(slice);
            slice
        } else {
            heap = storage.unpack();
            &mut heap
        };
        let refs = Self::remap_first_use(&self.palette, indices, self.aliases.is_some());
        let bits = bits_for_palette(refs.len(), self.min_bits);
        // Already minimal in first-use order at the same width: the palette
        // and storage the cells came in with are the compacted ones, so
        // neither the tags nor the packed cells need rebuilding.
        if refs.len() == self.palette.len()
            && bits == self.bits()
            && refs
                .iter()
                .zip(&self.palette)
                .all(|(used, slot)| std::ptr::eq(*used, slot))
        {
            self.aliases = None;
            return Ok(());
        }
        let new_palette: Vec<Tag> = refs.into_iter().cloned().collect();
        self.storage = if bits == 0 {
            None
        } else {
            let words = Self::pack_words(indices, bits);
            Some(
                PackedStorage::from_words(bits, self.entries, words)
                    .map_err(|e| invalid(e.to_string()))?,
            )
        };
        self.palette = new_palette;
        // The rebuilt palette holds each tag once, so no slot aliases another.
        self.aliases = None;
        Ok(())
    }

    /// `PalettedContainer.pack`: the cells re-encoded into a fresh palette in
    /// first-use order, so a slot no cell holds any more is not written and the
    /// bit count is the one for the entries that remain. Saving the palette as
    /// it is would keep a state a block edit replaced and pack wider than
    /// vanilla writes for the same cells.
    pub fn to_nbt(&self) -> Tag {
        let mut map = self.extra.clone();
        let Some(storage) = &self.storage else {
            map.insert(key("palette"), Tag::List(vec![self.palette[0].clone()]));
            return Tag::Compound(map);
        };
        if storage.bits() == 4 && self.palette.len() <= 16 && self.aliases.is_none() {
            let (remap16, new_order, new_len, identity) =
                Self::first_use_order_u4(storage.words(), self.entries, self.palette.len());
            let bits = bits_for_palette(new_len, self.min_bits);
            if bits == 0 || bits == 4 {
                let palette = new_order[..new_len]
                    .iter()
                    .map(|&old| self.palette[old].clone())
                    .collect();
                map.insert(key("palette"), Tag::List(palette));
                if bits == 4 {
                    let words: Vec<i64> = if identity && self.entries.is_multiple_of(16) {
                        storage.words().iter().map(|&w| w as i64).collect()
                    } else {
                        let mut remapped = vec![0u64; storage.words().len()];
                        horizon_simd::pack::remap_u4_words(
                            storage.words(),
                            &remap16,
                            &mut remapped,
                        );
                        let rem = self.entries % 16;
                        if rem != 0
                            && let Some(last) = remapped.last_mut()
                        {
                            *last &= (1u64 << (rem * 4)) - 1;
                        }
                        remapped.into_iter().map(|w| w as i64).collect()
                    };
                    map.insert(key("data"), Tag::LongArray(words));
                }
                return Tag::Compound(map);
            }
        }
        // A section's cells fit the stack buffer a section-sized unpack
        // needs; only an oversized container pays for the heap copy.
        let mut stack = [0u32; 4096];
        let mut heap;
        let ids: &mut [u32] = if self.entries <= stack.len() {
            let slice = &mut stack[..self.entries];
            storage.unpack_into(slice);
            slice
        } else {
            heap = storage.unpack();
            &mut heap
        };
        if let Some(aliases) = &self.aliases {
            for id in ids.iter_mut() {
                if let Some(&first) = aliases.get(*id as usize) {
                    *id = first;
                }
            }
        }
        let mut palette = Vec::with_capacity(self.palette.len().min(self.entries));
        let mut remap = vec![u32::MAX; self.palette.len()];
        for id in ids.iter_mut() {
            let saved = &mut remap[*id as usize];
            if *saved == u32::MAX {
                *saved = palette.len() as u32;
                palette.push(self.palette[*id as usize].clone());
            }
            *id = *saved;
        }
        let bits = bits_for_palette(palette.len(), self.min_bits);
        map.insert(key("palette"), Tag::List(palette));
        if bits > 0 {
            // Packed fresh rather than copied from the stored words: a loaded
            // storage keeps its input's padding bits, which a save does not.
            let words = Self::pack_words(ids, bits)
                .into_iter()
                .map(|word| word as i64)
                .collect();
            map.insert(key("data"), Tag::LongArray(words));
        }
        Tag::Compound(map)
    }
}

/// Resolve duplicate imported palette tags once, not once per cell on every save.
fn duplicate_palette_slots(palette: &[Tag]) -> Option<Box<[u32]>> {
    // Small palettes dominate chunk sections: scanning for an earlier equal
    // tag avoids hashing every Tag (usually a compound) into a throwaway
    // HashMap. Larger palettes keep the hash index.
    if palette.len() > 16 {
        use std::collections::hash_map::Entry;

        let mut seen = HashMap::with_capacity(palette.len());
        let mut aliases: Option<Box<[u32]>> = None;
        for (id, tag) in (0u32..).zip(palette) {
            match seen.entry(tag) {
                Entry::Vacant(slot) => {
                    slot.insert(id);
                }
                Entry::Occupied(slot) => {
                    let aliases =
                        aliases.get_or_insert_with(|| (0..palette.len() as u32).collect());
                    aliases[id as usize] = *slot.get();
                }
            }
        }
        return aliases;
    }
    let mut aliases: Option<Box<[u32]>> = None;
    for (id, tag) in palette.iter().enumerate() {
        if let Some(first) = palette[..id].iter().position(|t| t == tag) {
            let aliases = aliases.get_or_insert_with(|| (0..palette.len() as u32).collect());
            aliases[id] = first as u32;
        }
    }
    aliases
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BlockState {
    pub name: String,
    pub properties: BlockProperties,
}
impl BlockState {
    pub fn to_nbt(&self) -> Tag {
        let mut map = Compound::new();
        map.insert(key("id"), Tag::String(key(&self.name)));
        if !self.properties.is_empty() {
            map.insert(
                key("properties"),
                Tag::Compound(
                    self.properties
                        .iter()
                        .map(|(k, v)| (key(k), Tag::String(key(v))))
                        .collect(),
                ),
            );
        }
        Tag::Compound(map)
    }
    pub fn from_nbt(tag: &Tag) -> io::Result<Self> {
        if let Tag::String(name) = tag {
            return Ok(Self {
                name: name.to_string().map_err(|e| invalid(e.to_string()))?,
                properties: BlockProperties::new(),
            });
        }
        let Some(Tag::String(name)) = tag.get("id") else {
            return Err(invalid("block state is missing id"));
        };
        let mut properties = Vec::new();
        if let Some(tag) = tag.get("properties") {
            let Tag::Compound(map) = tag else {
                return Err(invalid("block properties are not a compound"));
            };
            for (k, v) in map {
                let Tag::String(v) = v else {
                    return Err(invalid("block property is not a string"));
                };
                properties.push((
                    k.to_string().map_err(|e| invalid(e.to_string()))?,
                    v.to_string().map_err(|e| invalid(e.to_string()))?,
                ));
            }
        }
        Ok(Self {
            name: name.to_string().map_err(|e| invalid(e.to_string()))?,
            properties: properties.into_iter().collect(),
        })
    }
}

/// `SerializableChunkData.postLoadChunk`: the entities a saved full chunk keeps in its own
/// `entities` list, which `ServerLevel.addLegacyChunkEntities` adds as the chunk loads. Only a
/// chunk last saved before 1.17 gave entities files of their own (`entities/`) has any; saving a
/// full chunk writes no such list.
pub fn legacy_entities(root: &Tag) -> Vec<Tag> {
    match root.get("entities") {
        Some(Tag::List(entities)) => entities.clone(),
        _ => Vec::new(),
    }
}

#[derive(Clone, Debug)]
pub struct ChunkData {
    root: NamedTag,
    position: ChunkPos,
}
impl ChunkData {
    pub fn new(mut root: NamedTag) -> io::Result<Self> {
        // `SerializableChunkData.parse` reads the position with
        // `getIntOr("xPos", 0)` and `getIntOr("zPos", 0)`, so a chunk that does
        // not carry them is the chunk at 0, 0; `Tag.asInt` also takes the
        // narrower integer tags, not only `Int`.
        let position = ChunkPos::new(
            int_or_zero(&root.tag, "xPos"),
            int_or_zero(&root.tag, "zPos"),
        );
        let Some(Tag::Int(version)) = root.tag.get("DataVersion") else {
            return Err(invalid("chunk is missing DataVersion"));
        };
        if *version != WORLD_DATA_VERSION {
            return Err(invalid(format!(
                "expected DataVersion {WORLD_DATA_VERSION}, got {version}; data fixing is not implemented"
            )));
        }
        // `SerializableChunkData.parse` reads `getListOrEmpty("sections")`, so a
        // chunk without one is a chunk with no sections. Keep an empty list in
        // the tag: that is what the writer would put there, and every reader
        // below finds it.
        if !matches!(root.tag.get("sections"), Some(Tag::List(_))) {
            let Tag::Compound(map) = &mut root.tag else {
                unreachable!()
            };
            map.insert(key("sections"), Tag::List(Vec::new()));
        }
        let Tag::List(sections) = root.tag.get("sections").unwrap() else {
            unreachable!()
        };
        let mut seen = std::collections::BTreeSet::new();
        for section in sections {
            let Some(Tag::Byte(y)) = section.get("Y") else {
                return Err(invalid("section is missing byte Y"));
            };
            if !seen.insert(*y) {
                return Err(invalid("duplicate section Y"));
            }
        }
        Ok(Self { root, position })
    }
    pub fn position(&self) -> ChunkPos {
        self.position
    }
    pub fn into_nbt(self) -> NamedTag {
        self.root
    }
    pub fn root(&self) -> &NamedTag {
        &self.root
    }

    pub fn saved_ticks(
        &self,
        kind: TickKind,
        resolve: impl FnMut(&str) -> Option<TickTypeId>,
    ) -> io::Result<ChunkTicks> {
        let Some(tag) = self.root.tag.get(kind.field()) else {
            return Ok(ChunkTicks::default());
        };
        let mut ticks = tick_data::read_list(tag, resolve)?;
        ticks.retain(|tick| tick.pos.chunk() == self.position);
        Ok(ChunkTicks::from_saved(ticks))
    }

    pub fn set_saved_ticks(
        &mut self,
        kind: TickKind,
        ticks: &[SavedTick],
        name: impl FnMut(TickTypeId) -> Option<String>,
    ) -> io::Result<()> {
        if ticks.iter().any(|tick| tick.pos.chunk() != self.position) {
            return Err(invalid("saved tick is outside this chunk"));
        }
        let tag = tick_data::write_list(ticks, name)?;
        let Tag::Compound(map) = &mut self.root.tag else {
            unreachable!()
        };
        map.insert(key(kind.field()), tag);
        Ok(())
    }

    fn section_index(&self, block: BlockPos) -> io::Result<Option<usize>> {
        if block.chunk() != self.position {
            return Err(invalid("block is outside this chunk"));
        }
        let section_y = i8::try_from(block.y >> 4)
            .map_err(|_| invalid("block height outside saved section range"))?;
        let Tag::List(sections) = self.root.tag.get("sections").unwrap() else {
            unreachable!()
        };
        Ok(sections
            .iter()
            .position(|s| s.get("Y") == Some(&Tag::Byte(section_y))))
    }

    pub fn block(&self, block: BlockPos) -> io::Result<Option<BlockState>> {
        let Some(index) = self.section_index(block)? else {
            return Ok(None);
        };
        let Tag::List(sections) = self.root.tag.get("sections").unwrap() else {
            unreachable!()
        };
        let Some(container) = sections[index].get("block_states") else {
            return Ok(None);
        };
        let palette = PalettedContainer::from_nbt(container, 4096, 4)?;
        Ok(Some(BlockState::from_nbt(
            palette.get(block.section_index())?,
        )?))
    }

    /// Storage-only mutation. The caller must arrange simulation-derived updates
    /// before treating this as a gameplay block placement.
    pub fn set_block_data(&mut self, block: BlockPos, state: BlockState) -> io::Result<BlockState> {
        let index = self
            .section_index(block)?
            .ok_or_else(|| invalid("section is not present"))?;
        let Tag::List(sections) = self.root.tag.get_mut("sections").unwrap() else {
            unreachable!()
        };
        let container = sections[index]
            .get_mut("block_states")
            .ok_or_else(|| invalid("section has no block-state data"))?;
        let mut palette = PalettedContainer::from_nbt(container, 4096, 4)?;
        let old = BlockState::from_nbt(palette.get(block.section_index())?)?;
        palette.set(block.section_index(), state.to_nbt())?;
        *container = palette.to_nbt();
        Ok(old)
    }
}

/// Resident section: 4,096 blocks stored as numeric palette entries. Uniform
/// sections have no word array; property strings live in the shared registry.
/// Palettes are almost always tiny, so a local id is a scan of that vector
/// (the resident container does the same) with the last lookup cached: a run
/// of one state costs a compare, and no section allocates a hash table.
fn id_in(
    palette: &[BlockStateId],
    counts: &[u16],
    last: &mut u32,
    state: BlockStateId,
) -> Option<u32> {
    // `last` is the cached palette slot (`u32::MAX` for none); the cached
    // state is that slot's entry, overwritten whenever the slot is reused.
    if *last != u32::MAX && palette[*last as usize] == state && counts[*last as usize] != 0 {
        return Some(*last);
    }
    // A dead slot is still on `free`; reviving it without removing it there
    // would let the next new state overwrite it. Only live slots count.
    let id = palette
        .iter()
        .zip(counts)
        .position(|(&v, &count)| count != 0 && v == state)? as u32;
    *last = id;
    Some(id)
}
#[cold]
/// `CompoundTag.getIntOr(name, 0)`: the tag as Java's `Tag.asInt` reads it,
/// which is any integer tag, or 0.
fn int_or_zero(tag: &Tag, name: &str) -> i32 {
    match tag.get(name) {
        Some(Tag::Byte(v)) => i32::from(*v),
        Some(Tag::Short(v)) => i32::from(*v),
        Some(Tag::Int(v)) => *v,
        Some(Tag::Long(v)) => *v as i32,
        _ => 0,
    }
}
fn out_of_bounds() -> io::Error {
    invalid("section index out of bounds")
}
#[allow(clippy::box_collection)] // `free`: boxing keeps an empty list one pointer inline
#[derive(Clone)]
pub struct BlockSection {
    palette: Vec<BlockStateId>,
    // Cached palette slot for `id_in` (`u32::MAX` for none).
    last: u32,
    counts: Vec<u16>,
    // Boxed: most sections never free a slot, so the empty list costs one
    // pointer inline instead of a `Vec` header in every resident section.
    free: Option<Box<Vec<u32>>>,
    // Boxed for the same reason: a uniform section (the common case) would
    // otherwise carry the whole `PackedStorage` header inline.
    storage: Option<Box<PackedStorage>>,
    registry: BlockRegistry,
    // Boxed: sections loaded from NBT usually carry no keys beyond
    // `palette`/`data`, so the empty map costs one pointer inline.
    extra: Option<Box<Compound>>,
}
impl BlockSection {
    /// The section's heap bytes: its packed storage, and its palette, counts
    /// and free list (`horizon-ctl memory`; extra NBT not counted).
    pub fn heap_bytes(&self) -> [usize; 2] {
        let mut free_bytes = 0;
        if let Some(free) = &self.free {
            free_bytes =
                free.capacity() * std::mem::size_of::<u32>() + std::mem::size_of::<Vec<u32>>();
        }
        [
            self.storage
                .as_ref()
                .map_or(0, |s| s.heap_bytes() + std::mem::size_of::<PackedStorage>()),
            self.palette.capacity() * std::mem::size_of::<BlockStateId>()
                + self.counts.capacity() * std::mem::size_of::<u16>()
                + free_bytes,
        ]
    }
    /// Bits per block of its packed storage, 0 for a single-state section.
    pub fn storage_bits(&self) -> u8 {
        self.storage.as_ref().map_or(0, |s| s.bits())
    }
    pub fn registry(&self) -> &BlockRegistry {
        &self.registry
    }
    pub fn uniform(state: BlockStateId, registry: &BlockRegistry) -> io::Result<Self> {
        if registry.state(state).is_none() {
            return Err(invalid("state ID outside registry"));
        }
        Ok(Self {
            palette: vec![state],
            last: 0,
            counts: vec![4096],
            free: None,
            storage: None,
            registry: registry.clone(),
            extra: None,
        })
    }
    /// Two or more different blocks, already packed. `counts` are how many
    /// of each there are, and every index is inside `palette`.
    pub(crate) fn from_packed(
        palette: Vec<BlockStateId>,
        counts: Vec<u16>,
        bits: u8,
        words: Vec<u64>,
        registry: &BlockRegistry,
    ) -> io::Result<Self> {
        if bits != bits_for_palette(palette.len(), 4) || palette.len() != counts.len() {
            return Err(invalid("invalid palette"));
        }
        let storage =
            PackedStorage::from_words(bits, 4096, words).map_err(|e| invalid(e.to_string()))?;
        Ok(Self {
            palette,
            last: 0,
            counts,
            free: None,
            storage: Some(Box::new(storage)),
            registry: registry.clone(),
            extra: None,
        })
    }
    /// The section [`set`](Self::set) leaves after writing `states` in index order over a
    /// section of `base` alone, built in one pass; `None` for a state outside the registry.
    pub(crate) fn from_states(
        states: &[u32; 4096],
        base: BlockStateId,
        registry: &BlockRegistry,
    ) -> Option<Self> {
        if states.iter().any(|&state| state as usize >= registry.len()) {
            return None;
        }
        let first = states[0];
        if states.iter().all(|&state| state == first) {
            return Self::uniform(BlockStateId(first), registry).ok();
        }
        let mut palette = vec![base];
        let mut counts = vec![0u16];
        let mut ids = [0u32; 4096];
        let (mut state, mut id) = (base.0, 0u32);
        for (slot, &next) in ids.iter_mut().zip(states) {
            if next != state {
                state = next;
                id = match palette.iter().position(|v| v.0 == next) {
                    Some(id) => id as u32,
                    None => {
                        palette.push(BlockStateId(next));
                        counts.push(0);
                        palette.len() as u32 - 1
                    }
                };
            }
            *slot = id;
            counts[id as usize] += 1;
        }
        let mut free = None;
        if counts[0] == 0 {
            // The last write took the last `base` block. A state new to the section takes over its
            // slot; any other leaves the slot free.
            let last = counts.len() - 1;
            if counts[last] == 1 && ids[4095] as usize == last {
                palette[0] = palette[last];
                counts[0] = 1;
                palette.pop();
                counts.pop();
                ids[4095] = 0;
            } else {
                free = Some(Box::new(vec![0]));
            }
        }
        let storage = PackedStorage::pack_from(bits_for_palette(palette.len(), 4), &ids).ok()?;
        Some(Self {
            palette,
            last: u32::MAX,
            counts,
            free,
            storage: Some(Box::new(storage)),
            registry: registry.clone(),
            extra: None,
        })
    }
    pub fn from_nbt(tag: &Tag, registry: &BlockRegistry) -> io::Result<Self> {
        let Tag::Compound(map) = tag else {
            return Err(invalid("palette container is not a compound"));
        };
        let palette_key = key("palette");
        let Some(Tag::List(palette_tags)) = map.get(&palette_key) else {
            return Err(invalid("missing palette list"));
        };
        if palette_tags.is_empty() {
            return Err(invalid("empty palette"));
        }
        if palette_tags.len() > i32::MAX as usize
            || palette_tags.iter().any(|t| matches!(t, Tag::End))
        {
            return Err(invalid("invalid palette"));
        }
        let bits = bits_for_palette(palette_tags.len(), 4);
        let data_key = key("data");
        if bits == 0 {
            let state = registry.resolve(&BlockState::from_nbt(&palette_tags[0])?)?;
            let mut section = Self::uniform(state, registry)?;
            let extra = extra_fields(map, &palette_key, &data_key, false);
            section.extra = (!extra.is_empty()).then(|| Box::new(extra));
            return Ok(section);
        }

        let Some(Tag::LongArray(words)) = map.get(&data_key) else {
            return Err(invalid("nonuniform palette is missing data"));
        };
        let storage =
            PackedStorage::from_words(bits, 4096, words.iter().map(|&w| w as u64).collect())
                .map_err(|e| invalid(e.to_string()))?;
        let mut indices = [0u32; 4096];
        storage.unpack_into(&mut indices);

        let palette_len = palette_tags.len();
        let mut counts = vec![0u16; palette_len];
        for &idx in &indices {
            let slot = counts
                .get_mut(idx as usize)
                .ok_or_else(|| invalid("palette index outside palette"))?;
            *slot += 1;
        }

        let resolved = palette_tags
            .iter()
            .map(|t| registry.resolve(&BlockState::from_nbt(t)?))
            .collect::<io::Result<Vec<_>>>()?;
        let extra = extra_fields(map, &palette_key, &data_key, true);
        let extra = (!extra.is_empty()).then(|| Box::new(extra));

        let mut live_count = 0usize;
        let mut first_live = 0usize;
        let mut has_duplicates = false;
        if palette_len <= 64 {
            for (i, (&state, &count)) in resolved.iter().zip(&counts).enumerate() {
                if count == 0 {
                    continue;
                }
                if live_count == 0 {
                    first_live = i;
                } else if !has_duplicates
                    && resolved[..i]
                        .iter()
                        .zip(&counts[..i])
                        .any(|(&prev, &prev_count)| prev_count != 0 && prev == state)
                {
                    has_duplicates = true;
                }
                live_count += 1;
            }
        } else {
            let mut seen = HashMap::with_capacity(palette_len);
            for (i, (&state, &count)) in resolved.iter().zip(&counts).enumerate() {
                if count == 0 {
                    continue;
                }
                if live_count == 0 {
                    first_live = i;
                }
                if seen.insert(state, i).is_some() {
                    has_duplicates = true;
                }
                live_count += 1;
            }
        }

        if live_count == 1 {
            let mut section = Self::uniform(resolved[first_live], registry)?;
            section.extra = extra;
            return Ok(section);
        }

        if !has_duplicates {
            let free = if live_count < palette_len {
                let mut free = Vec::with_capacity(palette_len - live_count);
                for (i, &count) in counts.iter().enumerate() {
                    if count == 0 {
                        free.push(i as u32);
                    }
                }
                Some(Box::new(free))
            } else {
                None
            };
            return Ok(Self {
                last: first_live as u32,
                palette: resolved,
                counts,
                free,
                storage: Some(Box::new(storage)),
                registry: registry.clone(),
                extra,
            });
        }

        // Duplicate live states in NBT palette: merge them into unique live slots.
        let mut dedup_palette = Vec::with_capacity(live_count);
        let mut dedup_counts = Vec::with_capacity(live_count);
        let mut remap = vec![0u32; palette_len];
        let mut state_to_slot = HashMap::with_capacity(live_count);
        for (i, (&state, &count)) in resolved.iter().zip(&counts).enumerate() {
            if count == 0 {
                continue;
            }
            let slot = *state_to_slot.entry(state).or_insert_with(|| {
                let id = dedup_palette.len() as u32;
                dedup_palette.push(state);
                dedup_counts.push(0);
                id
            });
            dedup_counts[slot as usize] += count;
            remap[i] = slot;
        }
        if dedup_palette.len() == 1 {
            let mut section = Self::uniform(dedup_palette[0], registry)?;
            section.extra = extra;
            return Ok(section);
        }
        let dedup_bits = bits_for_palette(dedup_palette.len(), 4);
        for id in &mut indices {
            *id = remap[*id as usize];
        }
        let dedup_storage =
            PackedStorage::pack_from(dedup_bits, &indices).map_err(|e| invalid(e.to_string()))?;
        Ok(Self {
            last: 0,
            palette: dedup_palette,
            counts: dedup_counts,
            free: None,
            storage: Some(Box::new(dedup_storage)),
            registry: registry.clone(),
            extra,
        })
    }
    /// Test current distinct states without unpacking all 4,096 cells. The
    /// predicate should be pure; unused palette slots are intentionally skipped.
    pub fn any_state(&self, mut predicate: impl FnMut(BlockStateId) -> bool) -> bool {
        self.palette
            .iter()
            .zip(&self.counts)
            .any(|(&state, &count)| count != 0 && predicate(state))
    }
    pub fn bits(&self) -> u8 {
        self.storage.as_ref().map_or(0, |s| s.bits())
    }
    #[inline]
    pub fn get(&self, index: usize) -> io::Result<BlockStateId> {
        if index >= 4096 {
            return Err(out_of_bounds());
        }
        Ok(self.state(index))
    }
    /// Every state in index order, as [`state`](Self::state) reads them one by
    /// one, unpacked word by word.
    pub(crate) fn fill_states(&self, out: &mut [u32; 4096]) {
        match &self.storage {
            None => out.fill(self.palette[0].0),
            Some(storage) if storage.bits() == 4 => {
                let len = self.palette.len().min(16);
                let mut map = [0u32; 16];
                for (dst, &state) in map.iter_mut().zip(&self.palette[..len]) {
                    *dst = state.0;
                }
                horizon_simd::unpack::unpack_u4_mapped_u32(storage.words(), &map[..len], out);
            }
            Some(storage) => {
                storage.unpack_into(out);
                for v in out.iter_mut() {
                    *v = self.palette[*v as usize].0;
                }
            }
        }
    }
    /// The state at `index`, which must be below 4096 (a `local_index`).
    #[inline]
    pub(crate) fn state(&self, index: usize) -> BlockStateId {
        debug_assert!(index < 4096);
        let id = self.storage.as_ref().map_or(0, |s| s.read(index));
        self.palette[id as usize]
    }
    /// The state of every block, when the section stores only one (no
    /// word array).
    #[inline]
    pub(crate) fn uniform_state(&self) -> Option<BlockStateId> {
        self.storage.is_none().then(|| self.palette[0])
    }
    /// Raw packed storage (`bits`, `words`) plus palette and live counts for a
    /// non-uniform section, or `None` when the section is uniform.
    #[inline]
    pub(crate) fn packed_palette(&self) -> Option<(u8, &[u64], &[BlockStateId], &[u16])> {
        let storage = self.storage.as_deref()?;
        Some((storage.bits(), storage.words(), &self.palette, &self.counts))
    }
    // Keep the 16 KiB scratch buffer off the common single-block write path.
    #[inline(never)]
    fn widen(storage: &PackedStorage, bits: u8) -> io::Result<PackedStorage> {
        let mut ids = [0u32; 4096];
        storage.unpack_into(&mut ids);
        PackedStorage::pack_from(bits, &ids).map_err(|e| invalid(e.to_string()))
    }

    pub fn set(&mut self, index: usize, state: BlockStateId) -> io::Result<BlockStateId> {
        if index >= 4096 {
            return Err(invalid("section index out of bounds"));
        }
        if state.0 as usize >= self.registry.len() {
            return Err(invalid("state ID outside registry"));
        }
        // A uniform section has one palette slot, all 4,096 blocks and no free
        // slots, so a write either matches it or grows it to two states.
        let Some(storage) = self.storage.as_ref() else {
            debug_assert!(
                self.palette.len() == 1
                    && self.counts == [4096]
                    && self.free.as_ref().is_none_or(|f| f.is_empty())
            );
            let old = self.palette[0];
            if old == state {
                return Ok(old);
            }
            let bits = bits_for_palette(2, 4);
            let mut storage = PackedStorage::new(bits, 4096).map_err(|e| invalid(e.to_string()))?;
            storage.write(index, 1);
            self.storage = Some(Box::new(storage));
            self.palette.push(state);
            self.counts[0] = 4095;
            self.counts.push(1);
            self.last = 1;
            return Ok(old);
        };
        // The slot at `index` is the old state's id, so no palette lookup is
        // needed for it; only the new state has to be resolved. Reading and
        // writing that slot share one position computation; growing the palette
        // re-packs the storage, which looks the position up again.
        let mut slot = storage.slot_of(index);
        let old_id = storage.read_at(slot);
        let old = self.palette[old_id as usize];
        if old == state {
            return Ok(old);
        }
        let id = match id_in(&self.palette, &self.counts, &mut self.last, state) {
            Some(id) => id,
            None if self.counts[old_id as usize] == 1 => {
                // Replacing the last occurrence can reuse its slot without repacking.
                self.palette[old_id as usize] = state;
                self.last = old_id;
                return Ok(old);
            }
            None => {
                if let Some(id) = self.free.as_mut().and_then(|f| f.pop()) {
                    self.palette[id as usize] = state;
                    self.last = id;
                    id
                } else {
                    let id = self.palette.len() as u32;
                    let next_bits = bits_for_palette(self.palette.len() + 1, 4);
                    if next_bits != self.bits() {
                        let storage = Self::widen(storage, next_bits)?;
                        slot = storage.slot_of(index);
                        self.storage = Some(Box::new(storage));
                    }
                    self.palette.push(state);
                    self.counts.push(0);
                    self.last = id;
                    id
                }
            }
        };
        self.storage.as_mut().unwrap().write_at(slot, id);
        // Both counts are read once and written back once: the two checks below
        // use the values this call produced.
        let old_count = self.counts[old_id as usize] - 1;
        self.counts[old_id as usize] = old_count;
        let new_count = self.counts[id as usize] + 1;
        self.counts[id as usize] = new_count;
        if old_count == 0 {
            self.free
                .get_or_insert_with(|| Box::new(Vec::new()))
                .push(old_id);
            if self.last == old_id {
                self.last = u32::MAX;
            }
        }
        if new_count == 4096 {
            self.palette = vec![state];
            self.last = 0;
            self.counts = vec![4096];
            if let Some(free) = &mut self.free {
                free.clear();
            }
            self.storage = None;
        }
        Ok(old)
    }
    /// Write `len` consecutive values at (`x`, `y_start..y_start+len`, `z`) with
    /// `state`, all inside this section. Resolves the palette id once, then writes
    /// the rest directly; returns how many previous blocks were `air` so the
    /// caller can update its non-air count. The final palette and counts match
    /// `len` calls to `set` in the same top-down order.
    pub fn fill_run(
        &mut self,
        x: i32,
        y_start: i32,
        z: i32,
        len: i32,
        state: BlockStateId,
        air: BlockStateId,
    ) -> io::Result<u16> {
        if !(0..16).contains(&x)
            || !(0..16).contains(&z)
            || len <= 0
            || y_start < 0
            || y_start + len > 16
        {
            return Err(invalid("section fill outside its bounds"));
        }
        let index = |y: i32| ((y as usize) << 8) | ((z as usize) << 4) | x as usize;
        let top = y_start + len - 1;
        let mut added = 0u16;
        // The first write takes the general path: it may add the state to the
        // palette, allocate storage, or find the section already uniform.
        let old = self.set(index(top), state)?;
        if old == air {
            added += 1;
        }
        let Some(id) = id_in(&self.palette, &self.counts, &mut self.last, state) else {
            return Ok(added);
        };
        // Ids are unique among live palette slots, so a cell already holds
        // `state` exactly when it holds `id`, and held `air` exactly when it
        // held `air_id` (written as a sentinel: no slot is that large).
        let air_id = id_in(&self.palette, &self.counts, &mut self.last, air).unwrap_or(u32::MAX);
        let head = index(top);
        // A run in one column moves 256 entries per Y. While a word holds a
        // whole number of those steps (every width generation produces: 1, 2, 4,
        // 8, 16 and 32 bits per entry) the bit shift stays put, so the run walks
        // its words directly. Other widths step the shift as well and go one
        // `set` per block: the palette edits and non-air counts are the same,
        // and the run's state is already in the palette by now.
        const STRIDE: usize = 1 << 8;
        let fixed = match self.storage.as_ref() {
            // No word array: every block already is what the first write wrote.
            None => return Ok(added),
            Some(storage) => storage.fixed_shift(STRIDE),
        };
        if !fixed {
            // A cell that already held the run's state is not counted, so a run
            // of air over air adds nothing here; the top block above is counted
            // either way.
            for y in (y_start..top).rev() {
                if self.set(index(y), state)? == air && state != air {
                    added += 1;
                }
            }
            return Ok(added);
        }
        let counts = &mut self.counts;
        let free = &mut self.free;
        let last = &mut self.last;
        // `counts[id]` is read nowhere in the loop, so its shares are added up.
        let mut gained = 0u16;
        let mut run = self
            .storage
            .as_mut()
            .expect("the section is not uniform")
            .word_run(head, STRIDE, id);
        // Counted down rather than iterated over the Y range: the range's own
        // bookkeeping was a sixth of the loop's instructions.
        let mut left = top - y_start;
        while left > 0 {
            left -= 1;
            let old_id = run.write_back();
            if old_id == id {
                continue;
            }
            gained += 1;
            let old_count = counts[old_id as usize] - 1;
            counts[old_id as usize] = old_count;
            if old_id == air_id {
                added += 1;
            }
            if old_count == 0 {
                free.get_or_insert_with(|| Box::new(Vec::new()))
                    .push(old_id);
                if *last == old_id {
                    *last = u32::MAX;
                }
            }
        }
        counts[id as usize] += gained;
        if self.counts[id as usize] == 4096 {
            self.palette = vec![state];
            self.last = 0;
            self.counts = vec![4096];
            if let Some(free) = &mut self.free {
                free.clear();
            }
            self.storage = None;
        }
        Ok(added)
    }
    pub fn compact(&mut self) -> io::Result<()> {
        let Some(storage) = &self.storage else {
            return Ok(());
        };
        if storage.bits() == 4 && self.palette.len() <= 16 {
            let live_slots = self.counts.iter().filter(|&&c| c != 0).count();
            if live_slots <= 1 {
                let live = self.counts.iter().position(|&c| c != 0).unwrap_or(0);
                let state = self.palette[live];
                self.palette = vec![state];
                self.counts = vec![4096];
                self.last = 0;
                self.storage = None;
                if let Some(free) = &mut self.free {
                    free.clear();
                }
                return Ok(());
            }
            let (remap16, new_order, new_len, identity) =
                PalettedContainer::first_use_order_u4(storage.words(), 4096, live_slots);
            let mut new_palette = Vec::with_capacity(new_len);
            let mut new_counts = Vec::with_capacity(new_len);
            for &old in &new_order[..new_len] {
                new_palette.push(self.palette[old]);
                new_counts.push(self.counts[old]);
            }
            debug_assert!(
                new_len == live_slots
                    && new_counts.iter().map(|&c| u32::from(c)).sum::<u32>() == 4096,
                "BlockSection::counts out of sync with packed storage"
            );
            if !identity {
                self.storage.as_mut().unwrap().remap_u4_in_place(&remap16);
            }
            self.last = 0;
            self.palette = new_palette;
            self.counts = new_counts;
            if let Some(free) = &mut self.free {
                free.clear();
            }
            return Ok(());
        }
        let mut indices = [0u32; 4096];
        storage.unpack_into(&mut indices);
        let mut old_to_new = vec![u32::MAX; self.palette.len()];
        let mut new_palette = Vec::with_capacity(self.palette.len());
        let mut new_counts = Vec::with_capacity(self.palette.len());
        for id in indices.iter_mut() {
            let old = *id as usize;
            let mapped = old_to_new[old];
            if mapped != u32::MAX {
                *id = mapped;
                new_counts[mapped as usize] += 1;
            } else {
                let new_id = new_palette.len() as u32;
                old_to_new[old] = new_id;
                new_palette.push(self.palette[old]);
                new_counts.push(1);
                *id = new_id;
            }
        }
        let bits = bits_for_palette(new_palette.len(), 4);
        self.storage = if bits == 0 {
            None
        } else {
            let packed =
                PackedStorage::pack_from(bits, &indices).map_err(|e| invalid(e.to_string()))?;
            Some(Box::new(packed))
        };
        // `new_palette` is never empty: the section held 4,096 cells.
        self.last = 0;
        self.palette = new_palette;
        self.counts = new_counts;
        if let Some(free) = &mut self.free {
            free.clear();
        }
        Ok(())
    }
    pub fn to_nbt(&self) -> io::Result<Tag> {
        let mut map = self.extra.as_deref().cloned().unwrap_or_default();
        let palette = self
            .palette
            .iter()
            .map(|id| {
                self.registry
                    .state(*id)
                    .map(BlockState::to_nbt)
                    .ok_or_else(|| invalid("state ID outside registry"))
            })
            .collect::<io::Result<Vec<_>>>()?;
        map.insert(key("palette"), Tag::List(palette));
        if let Some(storage) = &self.storage {
            map.insert(
                key("data"),
                Tag::LongArray(storage.words().iter().map(|&w| w as i64).collect()),
            );
        }
        Ok(Tag::Compound(map))
    }
}

pub(crate) mod replace;
#[cfg(test)]
mod tests;
