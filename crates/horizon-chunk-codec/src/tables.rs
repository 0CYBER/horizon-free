use crate::{invalid, native::put_varint};
use horizon_client_lib::{biome::Biomes, save::BackendContext};
use horizon_world::{
    fluid::{FluidKind, ModFluidType, with_mod_fluid_types},
    registry::{BlockRegistry, BlockStateId},
};
use std::{
    collections::HashMap,
    io,
    sync::{RwLock, Weak},
};
use xxhash_rust::xxh3::xxh3_64;

const BLOCK_MAP_MAGIC: &[u8; 8] = b"HZBLKMP1";
const NAME_MAP_MAGIC: &[u8; 8] = b"HZNAMMP1";
const MAP_VERSION: u32 = 1;
const MAP_HEADER: usize = 8 + 4 + 8 + 4;
/// Maximum serialized byte length accepted for a persisted registry map file.
pub const MAX_MAP_BYTES: usize = 64 * 1024 * 1024;
/// Most entries a persisted map may declare. A byte of the file can stand for an entry that takes 16 in memory, so
/// the file's size alone does not bound them. The block limits are over a hundred times vanilla's. Names are vanilla's
/// fluids with a source and a flowing one for each 16-bit `ModFluid` ID, or biomes, whose IDs are 16-bit.
const MAX_NAMES: usize = FluidKind::ALL.len() + 2 * (1 << 16);
const MAX_BLOCK_STRINGS: usize = 1 << 20;
const MAX_BLOCK_STATES: usize = 1 << 22;
const MAX_BLOCK_PROPERTIES: usize = 1 << 24;

type CountedHash = (usize, u64);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct TableHashes {
    pub blocks: CountedHash,
    pub biomes: CountedHash,
    pub fluids: CountedHash,
}

/// Serialized canonical maps for the active block, biome, and fluid tables.
/// Each file's payload hash matches the corresponding 64-bit hash in native
/// chunk record headers.
pub struct TableSnapshots {
    pub blocks: (u64, Vec<u8>),
    pub biomes: (u64, Vec<u8>),
    pub fluids: (u64, Vec<u8>),
}

/// Resolves persisted registry maps by the 64-bit XXH3-64 hash stamped in a
/// native chunk record header.
pub trait TableResolver: Send + Sync {
    fn blocks(&self, hash: u64) -> io::Result<Option<BlockMap>>;
    fn biomes(&self, hash: u64) -> io::Result<Option<NameMap>>;
    fn fluids(&self, hash: u64) -> io::Result<Option<NameMap>>;
}

/// Canonical snapshot of a [`BlockRegistry`] mapping every numeric state ID to
/// its block name and sorted `(key, value)` properties, plus block-tick IDs
/// derived from consecutive runs of block names in state ID order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockMap {
    strings: Vec<Box<str>>,
    names: Vec<u32>,
    starts: Vec<u32>,
    properties: Vec<(u32, u32)>,
    block_names: Vec<u32>,
    hash: u64,
}

/// Canonical snapshot of an ordered name table (biomes or fluids).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameMap {
    names: Vec<Box<str>>,
    hash: u64,
}

/// Cached mapping from a persisted [`BlockMap`] to the active [`BlockRegistry`].
pub(crate) struct BlockRemap {
    states: Vec<Option<u32>>,
    blocks: Vec<Option<u32>>,
    source: BlockMap,
}

/// Cached mapping from a persisted [`NameMap`] to the active biome or fluid table.
pub(crate) struct NameRemap {
    ids: Vec<Option<u32>>,
    source: NameMap,
}

impl BlockMap {
    pub fn encode(registry: &BlockRegistry) -> (usize, u64, Vec<u8>) {
        let (block_count, body) = encode_block_body(registry);
        let hash = xxh3_64(&body);
        (block_count, hash, wrap_map(BLOCK_MAP_MAGIC, hash, &body))
    }

    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        let (hash, body) = unwrap_map(bytes, BLOCK_MAP_MAGIC, "block registry map")?;
        let mut reader = MapReader(body);
        let state_count = reader.varint()? as usize;
        let string_count = reader.varint()? as usize;
        if string_count > body.len().min(MAX_BLOCK_STRINGS) {
            return Err(invalid("block registry map string count out of bounds"));
        }
        let mut strings = Vec::with_capacity(string_count);
        for _ in 0..string_count {
            strings.push(reader.string()?);
        }
        if state_count > body.len().min(MAX_BLOCK_STATES) {
            return Err(invalid("block registry map state count out of bounds"));
        }
        let mut names = Vec::with_capacity(state_count);
        let mut starts = Vec::with_capacity(state_count + 1);
        let mut properties = Vec::new();
        let mut block_names = Vec::new();
        let mut previous: Option<u32> = None;
        for _ in 0..state_count {
            let name = reader.varint()?;
            if name as usize >= strings.len() {
                return Err(invalid("block registry map name index out of bounds"));
            }
            if previous != Some(name) {
                previous = Some(name);
                block_names.push(name);
            }
            names.push(name);
            starts.push(
                u32::try_from(properties.len())
                    .map_err(|_| invalid("block registry map property table overflow"))?,
            );
            let prop_count = reader.varint()? as usize;
            if prop_count > (reader.0.len() / 2).min(MAX_BLOCK_PROPERTIES - properties.len()) {
                return Err(invalid("block registry map property count out of bounds"));
            }
            let mut last_key: Option<&str> = None;
            for _ in 0..prop_count {
                let key = reader.varint()?;
                let value = reader.varint()?;
                if key as usize >= strings.len() || value as usize >= strings.len() {
                    return Err(invalid("block registry map property index out of bounds"));
                }
                // Saved sorted by key, so a key that doesn't come after the last is repeated
                // or was never written by Horizon.
                let name: &str = &strings[key as usize];
                if last_key.is_some_and(|last| last >= name) {
                    return Err(invalid("block registry map property keys out of order"));
                }
                last_key = Some(name);
                properties.push((key, value));
            }
        }
        starts.push(
            u32::try_from(properties.len())
                .map_err(|_| invalid("block registry map property table overflow"))?,
        );
        if !reader.0.is_empty() {
            return Err(invalid("trailing bytes in block registry map"));
        }
        Ok(Self {
            strings,
            names,
            starts,
            properties,
            block_names,
            hash,
        })
    }

    pub fn state_count(&self) -> usize {
        self.names.len()
    }

    pub fn block_count(&self) -> usize {
        self.block_names.len()
    }

    pub fn hash(&self) -> u64 {
        self.hash
    }

    fn state_name(&self, id: u32) -> Option<&str> {
        Some(&self.strings[*self.names.get(id as usize)? as usize])
    }

    fn state_properties(&self, id: u32) -> impl Iterator<Item = (&str, &str)> {
        let range = match self.starts.get(id as usize..id as usize + 2) {
            Some(&[start, end]) => start as usize..end as usize,
            _ => 0..0,
        };
        self.properties[range]
            .iter()
            .map(|&(k, v)| (&*self.strings[k as usize], &*self.strings[v as usize]))
    }

    pub fn describe_state(&self, id: u32) -> String {
        let Some(name) = self.state_name(id) else {
            return format!("state {id}");
        };
        let props: Vec<String> = self
            .state_properties(id)
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        if props.is_empty() {
            name.to_owned()
        } else {
            format!("{name}[{}]", props.join(","))
        }
    }

    pub fn block_name(&self, block_id: u32) -> Option<&str> {
        Some(&self.strings[*self.block_names.get(block_id as usize)? as usize])
    }

    pub(crate) fn remap_to(self, registry: &BlockRegistry) -> BlockRemap {
        let mut props = Vec::new();
        let mut states = Vec::with_capacity(self.state_count());
        for id in 0..self.state_count() as u32 {
            let name = self.state_name(id).expect("state name");
            props.clear();
            props.extend(self.state_properties(id));
            states.push(registry.id_by_properties(name, &props).map(|sid| sid.0));
        }

        // Derive active block-tick IDs in consecutive block-name run order,
        // matching `SaveTables` and `encode_block_body`.
        let mut active_blocks: HashMap<&str, u32> = HashMap::new();
        let mut previous = None;
        let mut next_block_id = 0u32;
        for id in 0..registry.len() as u32 {
            let name = registry
                .state(BlockStateId(id))
                .expect("registry state")
                .name
                .as_str();
            if previous != Some(name) {
                previous = Some(name);
                active_blocks.entry(name).or_insert(next_block_id);
                next_block_id += 1;
            }
        }
        let blocks = self
            .block_names
            .iter()
            .map(|&idx| active_blocks.get(&*self.strings[idx as usize]).copied())
            .collect();

        BlockRemap {
            states,
            blocks,
            source: self,
        }
    }
}

/// The memory `strings` take, slots and text.
fn strings_bytes(strings: &Vec<Box<str>>) -> usize {
    let text: usize = strings.iter().map(|text| text.len()).sum();
    strings.capacity() * size_of::<Box<str>>() + text
}

impl BlockRemap {
    /// About how much memory this takes.
    pub(crate) fn bytes(&self) -> usize {
        let source = &self.source;
        // A vector's spare room counts too.
        (self.states.capacity() + self.blocks.capacity()) * size_of::<Option<u32>>()
            + (source.names.capacity() + source.starts.capacity() + source.block_names.capacity())
                * size_of::<u32>()
            + source.properties.capacity() * size_of::<(u32, u32)>()
            + strings_bytes(&source.strings)
    }

    pub(crate) fn old_block_count(&self) -> usize {
        self.blocks.len()
    }

    pub(crate) fn map_state(&self, id: u32) -> io::Result<u32> {
        let mapped = *self
            .states
            .get(id as usize)
            .ok_or_else(|| invalid("native block state ID outside stored registry"))?;
        mapped.ok_or_else(|| {
            invalid(format!(
                "native record block state table mismatch: '{}' is absent from active registry",
                self.source.describe_state(id)
            ))
        })
    }

    pub(crate) fn map_block_tick(&self, id: u32) -> io::Result<u32> {
        let mapped = *self
            .blocks
            .get(id as usize)
            .ok_or_else(|| invalid("saved block tick ID outside stored registry"))?;
        mapped.ok_or_else(|| {
            let name = self.source.block_name(id).unwrap_or("unknown");
            invalid(format!(
                "native record block state table mismatch: tick block '{name}' is absent from active registry"
            ))
        })
    }
}

impl NameMap {
    pub fn encode_biomes(biomes: &Biomes) -> io::Result<(usize, u64, Vec<u8>)> {
        let names = biome_names(biomes)?;
        let body = encode_name_body(&names);
        let hash = xxh3_64(&body);
        Ok((names.len(), hash, wrap_map(NAME_MAP_MAGIC, hash, &body)))
    }

    pub fn encode_fluids() -> (usize, u64, Vec<u8>) {
        with_mod_fluid_types(|fluids| {
            let names: Vec<_> = fluid_names(fluids).collect();
            let body = encode_name_body(&names);
            let hash = xxh3_64(&body);
            (names.len(), hash, wrap_map(NAME_MAP_MAGIC, hash, &body))
        })
    }

    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        let (hash, body) = unwrap_map(bytes, NAME_MAP_MAGIC, "name table map")?;
        let mut reader = MapReader(body);
        let count = reader.varint()? as usize;
        if count > body.len().min(MAX_NAMES) {
            return Err(invalid("name table map entry count out of bounds"));
        }
        let mut names = Vec::with_capacity(count);
        for _ in 0..count {
            let name = reader.string()?;
            if name.is_empty() {
                return Err(invalid("empty name in name table map"));
            }
            names.push(name);
        }
        if !reader.0.is_empty() {
            return Err(invalid("trailing bytes in name table map"));
        }
        Ok(Self { names, hash })
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn hash(&self) -> u64 {
        self.hash
    }

    pub fn names(&self) -> &[Box<str>] {
        &self.names
    }

    pub(crate) fn remap_biomes(self, biomes: &Biomes) -> io::Result<NameRemap> {
        let active = biome_names(biomes)?;
        let index: HashMap<&str, u32> = active
            .iter()
            .enumerate()
            .map(|(id, &name)| (name, id as u32))
            .collect();
        let ids = self
            .names
            .iter()
            .map(|name| index.get(name.as_ref()).copied())
            .collect();
        Ok(NameRemap { ids, source: self })
    }

    pub(crate) fn remap_fluids(self) -> NameRemap {
        with_mod_fluid_types(|fluids| {
            let index: HashMap<&str, u32> = fluid_names(fluids)
                .enumerate()
                .map(|(id, name)| (name, id as u32))
                .collect();
            let ids = self
                .names
                .iter()
                .map(|name| {
                    index
                        .get(name.as_ref())
                        .copied()
                        .filter(|&new_id| new_id != 0)
                })
                .collect();
            NameRemap { ids, source: self }
        })
    }
}

impl NameRemap {
    /// About how much memory this takes.
    pub(crate) fn bytes(&self) -> usize {
        self.ids.capacity() * size_of::<Option<u32>>() + strings_bytes(&self.source.names)
    }

    pub(crate) fn old_count(&self) -> usize {
        self.ids.len()
    }

    pub(crate) fn map_biome(&self, id: u32) -> io::Result<u32> {
        let mapped = *self
            .ids
            .get(id as usize)
            .ok_or_else(|| invalid("native biome ID outside stored table"))?;
        mapped.ok_or_else(|| {
            let name = self
                .source
                .names
                .get(id as usize)
                .map(Box::as_ref)
                .unwrap_or("unknown");
            invalid(format!(
                "native record biome table mismatch: '{name}' is absent from active biome table"
            ))
        })
    }

    pub(crate) fn map_fluid_tick(&self, id: u32) -> io::Result<u32> {
        let mapped = *self
            .ids
            .get(id as usize)
            .ok_or_else(|| invalid("saved fluid tick ID outside stored table"))?;
        mapped.ok_or_else(|| {
            let name = self
                .source
                .names
                .get(id as usize)
                .map(Box::as_ref)
                .unwrap_or("unknown");
            invalid(format!(
                "native record fluid table mismatch: '{name}' is absent from active fluid table"
            ))
        })
    }
}

/// Encode canonical snapshots for all three active tables in `context`.
pub fn table_snapshots(context: &BackendContext<'_>) -> io::Result<TableSnapshots> {
    let (_, blocks_hash, blocks_bytes) = BlockMap::encode(context.registry);
    let (_, biomes_hash, biomes_bytes) = NameMap::encode_biomes(context.biomes)?;
    let (_, fluids_hash, fluids_bytes) = NameMap::encode_fluids();
    Ok(TableSnapshots {
        blocks: (blocks_hash, blocks_bytes),
        biomes: (biomes_hash, biomes_bytes),
        fluids: (fluids_hash, fluids_bytes),
    })
}

fn wrap_map(magic: &[u8; 8], hash: u64, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(MAP_HEADER + body.len());
    out.extend_from_slice(magic);
    out.extend_from_slice(&MAP_VERSION.to_le_bytes());
    out.extend_from_slice(&hash.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn unwrap_map<'a>(bytes: &'a [u8], magic: &[u8; 8], what: &str) -> io::Result<(u64, &'a [u8])> {
    if bytes.len() < MAP_HEADER || bytes.len() > MAX_MAP_BYTES {
        return Err(invalid(format!("invalid {what} size")));
    }
    if &bytes[..8] != magic {
        return Err(invalid(format!("invalid {what} magic")));
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    if version != MAP_VERSION {
        return Err(invalid(format!("unsupported {what} version {version}")));
    }
    let hash = u64::from_le_bytes(bytes[12..20].try_into().unwrap());
    let len = u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as usize;
    let body = &bytes[MAP_HEADER..];
    if body.len() != len {
        return Err(invalid(format!("{what} body length mismatch")));
    }
    if xxh3_64(body) != hash {
        return Err(invalid(format!("{what} checksum mismatch")));
    }
    Ok((hash, body))
}

struct MapReader<'a>(&'a [u8]);

impl<'a> MapReader<'a> {
    fn byte(&mut self) -> io::Result<u8> {
        let (&first, rest) = self
            .0
            .split_first()
            .ok_or_else(|| invalid("truncated registry map"))?;
        self.0 = rest;
        Ok(first)
    }

    fn varint(&mut self) -> io::Result<u32> {
        let mut value = 0u32;
        for shift in (0..=28).step_by(7) {
            let byte = self.byte()?;
            if shift == 28 && byte > 0x0f {
                break;
            }
            value |= u32::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                if shift != 0 && byte == 0 {
                    break;
                }
                return Ok(value);
            }
        }
        Err(invalid("invalid varint in registry map"))
    }

    fn string(&mut self) -> io::Result<Box<str>> {
        let len = self.varint()? as usize;
        let (head, tail) = self
            .0
            .split_at_checked(len)
            .ok_or_else(|| invalid("truncated string in registry map"))?;
        self.0 = tail;
        let text =
            std::str::from_utf8(head).map_err(|_| invalid("invalid UTF-8 in registry map"))?;
        Ok(text.into())
    }
}

#[derive(Default)]
pub(crate) struct TableCache {
    blocks: Option<(Weak<dyn Send + Sync>, CountedHash)>,
    biome_names: Vec<String>,
    biome_hash: u64,
    fluid_names: Vec<&'static str>,
    fluid_hash: u64,
}

impl TableCache {
    pub(crate) fn get(
        cache: &RwLock<Self>,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> io::Result<TableHashes> {
        let identity = registry.state_table_identity();
        {
            let cache = cache.read().unwrap();
            if let Some(hashes) =
                with_mod_fluid_types(|fluids| cache.cached(&identity, biomes, fluids))
            {
                return Ok(hashes);
            }
        }
        let mut cache = cache.write().unwrap();
        with_mod_fluid_types(|fluids| cache.refresh(registry, identity, biomes, fluids))
    }

    fn cached(
        &self,
        identity: &Weak<dyn Send + Sync>,
        biomes: &Biomes,
        fluids: &[&'static ModFluidType],
    ) -> Option<TableHashes> {
        let (previous, blocks) = self.blocks.as_ref()?;
        (Weak::ptr_eq(previous, identity) && self.biomes_match(biomes) && self.fluids_match(fluids))
            .then(|| self.hashes(*blocks))
    }

    fn refresh(
        &mut self,
        registry: &BlockRegistry,
        identity: Weak<dyn Send + Sync>,
        biomes: &Biomes,
        fluids: &[&'static ModFluidType],
    ) -> io::Result<TableHashes> {
        let blocks = match &self.blocks {
            Some((previous, hash)) if Weak::ptr_eq(previous, &identity) => *hash,
            _ => {
                let hash = blocks(registry);
                self.blocks = Some((identity, hash));
                hash
            }
        };
        if !self.biomes_match(biomes) {
            let names = biome_names(biomes)?;
            self.biome_hash = hash_names(&names);
            self.biome_names = names.into_iter().map(str::to_owned).collect();
        }
        if !self.fluids_match(fluids) {
            let names: Vec<_> = fluid_names(fluids).collect();
            self.fluid_hash = hash_names(&names);
            self.fluid_names = names;
        }
        Ok(self.hashes(blocks))
    }

    fn biomes_match(&self, biomes: &Biomes) -> bool {
        !self.biome_names.is_empty()
            && self.biome_names.len() == biomes.list.len()
            && biomes
                .list
                .iter()
                .zip(&self.biome_names)
                .enumerate()
                .all(|(id, (biome, name))| {
                    &biome.name == name && usize::from(biomes.id(name)) == id
                })
    }

    fn fluids_match(&self, fluids: &[&'static ModFluidType]) -> bool {
        self.fluid_names.iter().copied().eq(fluid_names(fluids))
    }

    fn hashes(&self, blocks: CountedHash) -> TableHashes {
        TableHashes {
            blocks,
            biomes: (self.biome_names.len(), self.biome_hash),
            fluids: (self.fluid_names.len(), self.fluid_hash),
        }
    }
}

/// Unseeded XXH3-64 of the prototype RegistryMap body. First come the state
/// count and interned string count, then the strings (UTF-8 byte length and
/// bytes), then one row per numeric state ID: interned block name, property
/// count and interned key/value pairs. All integers are unsigned LEB128.
/// Properties sort lexicographically by key then value; strings are interned
/// on first use visiting each row's name, then each key and value in order.
/// SaveTables derives block tick IDs from the same rows, counting consecutive
/// runs of a block name in state ID order.
pub(crate) fn blocks(registry: &BlockRegistry) -> (usize, u64) {
    let (block_count, body) = encode_block_body(registry);
    (block_count, xxh3_64(&body))
}

fn encode_block_body(registry: &BlockRegistry) -> (usize, Vec<u8>) {
    let mut strings = Vec::new();
    let mut index = HashMap::new();
    let mut string_count = 0;
    let mut intern = |text: &str| {
        if let Some(&id) = index.get(text) {
            return id;
        }
        let id = string_count;
        string_count += 1;
        put_varint(&mut strings, text.len() as u32);
        strings.extend_from_slice(text.as_bytes());
        index.insert(text.to_owned(), id);
        id
    };
    let mut rows = Vec::new();
    let mut previous = None;
    let mut block_count = 0;
    for id in 0..registry.len() as u32 {
        let state = registry.state(BlockStateId(id)).expect("registry state");
        let name = state.name.as_str();
        if previous != Some(name) {
            previous = Some(name);
            block_count += 1;
        }
        put_varint(&mut rows, intern(name));
        // Property lists are a handful of pairs; keep the common case on the
        // stack and spill to a Vec only beyond it. Sorting `&str` pairs orders
        // exactly as the `&String` pairs did.
        let mut packed = [("", ""); 8];
        let mut count = 0usize;
        let mut spilled: Vec<(&str, &str)> = Vec::new();
        for (key, value) in &state.properties {
            if spilled.is_empty() && count < packed.len() {
                packed[count] = (key, value);
                count += 1;
                continue;
            }
            if spilled.is_empty() {
                spilled.extend_from_slice(&packed[..count]);
            }
            spilled.push((key, value));
        }
        let props: &mut [(&str, &str)] = if spilled.is_empty() {
            &mut packed[..count]
        } else {
            &mut spilled
        };
        props.sort_unstable();
        put_varint(&mut rows, props.len() as u32);
        for (key, value) in props.iter().copied() {
            put_varint(&mut rows, intern(key));
            put_varint(&mut rows, intern(value));
        }
    }
    let mut body = Vec::with_capacity(10 + strings.len() + rows.len());
    put_varint(&mut body, registry.len() as u32);
    put_varint(&mut body, string_count);
    body.extend(strings);
    body.extend(rows);
    (block_count, body)
}

fn biome_names(biomes: &Biomes) -> io::Result<Vec<&str>> {
    let mut names = biomes.registry_order();
    names.sort_unstable_by_key(|name| biomes.id(name));
    if names.is_empty()
        || names
            .iter()
            .enumerate()
            .any(|(id, name)| usize::from(biomes.id(name)) != id)
    {
        return Err(invalid("invalid biome ID table"));
    }
    Ok(names)
}

fn fluid_names<'a>(fluids: &'a [&'static ModFluidType]) -> impl Iterator<Item = &'static str> + 'a {
    FluidKind::ALL.into_iter().map(FluidKind::name).chain(
        fluids
            .iter()
            .flat_map(|fluid| [fluid.id.as_str(), fluid.flowing_id.as_str()]),
    )
}

fn encode_name_body(names: &[&str]) -> Vec<u8> {
    let mut body = Vec::new();
    put_varint(&mut body, names.len() as u32);
    for name in names {
        put_varint(&mut body, name.len() as u32);
        body.extend_from_slice(name.as_bytes());
    }
    body
}

fn hash_names(names: &[&str]) -> u64 {
    xxh3_64(&encode_name_body(names))
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_world::fluid::ModFluidRules;

    fn map(magic: &[u8; 8], counts: &[u32], rest: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        for &count in counts {
            put_varint(&mut body, count);
        }
        body.extend_from_slice(rest);
        wrap_map(magic, xxh3_64(&body), &body)
    }

    #[test]
    fn maps_with_more_entries_than_a_registry_holds_are_refused() {
        let refused = |result: io::Result<()>, why: &str| {
            let error = result.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains(why), "{error}");
        };
        let names = |count: usize, name: &[u8]| {
            let bytes = map(NAME_MAP_MAGIC, &[count as u32], &name.repeat(count));
            NameMap::decode(&bytes).map(drop)
        };
        names(MAX_NAMES, b"\x01a").unwrap();
        refused(names(MAX_NAMES + 1, b"\x01a"), "entry count");
        refused(names(1, b"\0"), "empty name");
        let count = MAX_BLOCK_STRINGS + 1;
        let strings = map(BLOCK_MAP_MAGIC, &[0, count as u32], &vec![0; count]);
        refused(BlockMap::decode(&strings).map(drop), "string count");
        let count = MAX_BLOCK_STATES + 1;
        let mut rows = b"\x01a".to_vec();
        rows.resize(2 + 2 * count, 0);
        let states = map(BLOCK_MAP_MAGIC, &[count as u32, 1], &rows);
        refused(BlockMap::decode(&states).map(drop), "state count");
    }

    #[test]
    fn a_state_with_repeated_or_unsorted_properties_is_refused() {
        // Two strings, "a" and "b", and one state named "a" with these (key, value) pairs.
        let map = |pairs: &[(u32, u32)]| {
            let mut body = Vec::new();
            put_varint(&mut body, 1);
            put_varint(&mut body, 2);
            body.extend_from_slice(b"\x01a\x01b");
            put_varint(&mut body, 0);
            put_varint(&mut body, pairs.len() as u32);
            for &(key, value) in pairs {
                put_varint(&mut body, key);
                put_varint(&mut body, value);
            }
            BlockMap::decode(&wrap_map(BLOCK_MAP_MAGIC, xxh3_64(&body), &body))
        };
        assert_eq!(
            map(&[(0, 1), (1, 0)]).unwrap().describe_state(0),
            "a[a=b,b=a]"
        );
        for pairs in [&[(0, 0), (0, 1)][..], &[(1, 0), (0, 0)]] {
            let error = map(pairs).unwrap_err().to_string();
            assert!(error.contains("out of order"), "{error}");
        }
    }

    #[test]
    fn a_fluid_table_past_65536_names_is_read_back() {
        let rules = ModFluidRules {
            tick_delay: 5,
            drop_off: 1,
            slope_find_distance: 4,
            converts_to_source: false,
        };
        let fluids: Vec<&'static ModFluidType> = (0..1 << 15)
            .map(|i| {
                &*Box::leak(Box::new(ModFluidType {
                    id: format!("test:f{i}"),
                    flowing_id: format!("test:flowing_f{i}"),
                    bucket: None,
                    entities: None,
                    rules,
                }))
            })
            .collect();
        let names: Vec<_> = fluid_names(&fluids).collect();
        assert!(names.len() > 1 << 16);
        let body = encode_name_body(&names);
        let read = NameMap::decode(&wrap_map(NAME_MAP_MAGIC, xxh3_64(&body), &body)).unwrap();
        assert!(read.names().iter().map(|name| &**name).eq(names));
    }

    #[test]
    fn warm_fluid_names_detect_registration_and_replacement() {
        let fluid = |flowing_id: &str| -> &'static ModFluidType {
            Box::leak(Box::new(ModFluidType {
                id: "test:fluid".into(),
                flowing_id: flowing_id.into(),
                bucket: None,
                entities: None,
                rules: ModFluidRules {
                    tick_delay: 5,
                    drop_off: 1,
                    slope_find_distance: 4,
                    converts_to_source: false,
                },
            }))
        };
        let first = [fluid("test:flowing_fluid")];
        let cache = TableCache {
            fluid_names: fluid_names(&first).collect(),
            ..TableCache::default()
        };
        assert!(cache.fluids_match(&first));
        assert!(!cache.fluids_match(&[]));
        assert!(!cache.fluids_match(&[fluid("test:other_flowing_fluid")]));
    }
}
