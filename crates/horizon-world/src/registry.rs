//! Runtime block-state IDs imported from a version-pinned registry data export.
//! This supplies identities and default properties, not block behavior.
mod data;
mod state_set;
pub use state_set::StateSet;
mod facts;
mod intern;
mod json;
mod saved_cache;
pub(crate) mod snapshot;
pub use json::BlockStateJsonCodec;
pub(crate) use json::java_integer;
use std::{
    collections::{BTreeMap, HashMap},
    hash::{DefaultHasher, Hash, Hasher},
    io,
    sync::atomic::{AtomicUsize, Ordering},
};
use {
    crate::{DATA_VERSION, chunk::BlockState, compression::invalid},
    horizon_core::nbt::Tag,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockStateId(pub u32);

/// An immutable numeric table together with one installation's write-once worker data.
/// Cloning shares that installation. State lookups still only borrow it.
#[derive(Clone)]
pub struct BlockRegistry(std::sync::Arc<RegistryInstallation>);

impl std::ops::Deref for BlockRegistry {
    type Target = RegistryInstallation;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Shared by the game and by every binding prepared from the same registry.
#[doc(hidden)]
pub struct RegistryInstallation {
    // For narrow caches (movement and network stamps) that can store only a
    // number, never reuse the address of a previously released registry.
    id: usize,
    /// Game-owned, immutable mod worker metadata for this numeric registry snapshot.
    /// Filled at resource resolution before any worker can use it; never shared across registries.
    pub mod_worker_resource: std::sync::OnceLock<std::sync::Arc<dyn std::any::Any + Send + Sync>>,
    /// Game-owned: per block state, the index of the installed code mod whose content it is
    /// (`u16::MAX`: none). Set once from this registry's own mod list, before its world ticks.
    pub code_block_owners: std::sync::OnceLock<Box<[u16]>>,
    /// Optional higher-layer template data transform, frozen before placement workers start.
    pub structure_block_entity_transform: std::sync::OnceLock<
        std::sync::Arc<
            dyn crate::worldgen::structure::block_entity_transform::BlockEntityTransform,
        >,
    >,
    data: std::sync::Arc<data::Data>,
    /// Saved palette entries by the NBT they came from ([`BlockRegistry::saved_state_id`]).
    /// A saved area repeats the same dozen states in every section of every
    /// column; this outlives one column, unlike the cache it replaces.
    saved_states: saved_cache::SavedStates,
    /// The same by the entry's bytes ([`BlockRegistry::saved_state_id_from`]).
    saved_state_bytes: saved_cache::SavedStates<Vec<u8>>,
}
// Bound retained cache entries across all live registries.
static SAVED_STATE_SLOTS: AtomicUsize = AtomicUsize::new(0);
const MAX_SAVED_STATES: usize = 8192;

fn saved_state_slots_left() -> bool {
    SAVED_STATE_SLOTS.load(Ordering::Relaxed) < MAX_SAVED_STATES
}

fn reserve_saved_state_slot() -> bool {
    let mut count = SAVED_STATE_SLOTS.load(Ordering::Relaxed);
    while count < MAX_SAVED_STATES {
        match SAVED_STATE_SLOTS.compare_exchange_weak(
            count,
            count + 1,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return true,
            Err(actual) => count = actual,
        }
    }
    false
}

fn release_saved_state_slots(count: usize) {
    SAVED_STATE_SLOTS.fetch_sub(count, Ordering::Relaxed);
}

// Bound both the count and size of cached keys. Unusual or oversized NBT is
// resolved normally without retaining it for the lifetime of the registry.
fn cacheable_saved_state(tag: &Tag) -> bool {
    fn short_string(tag: &Tag) -> bool {
        matches!(tag, Tag::String(s) if s.0.len() <= 128)
    }
    match tag {
        Tag::String(_) => short_string(tag),
        Tag::Compound(map) if map.len() <= 2 => map.iter().all(|(key, value)| {
            if key.0.iter().copied().eq("id".encode_utf16()) {
                short_string(value)
            } else if key.0.iter().copied().eq("properties".encode_utf16()) {
                matches!(value, Tag::Compound(props) if props.len() <= 16 && props.iter().all(|(k, v)| k.0.len() <= 128 && short_string(v)))
            } else {
                false
            }
        }),
        _ => false,
    }
}
/// The string-valued entries of a compound tag field, lossily decoded: a
/// missing or non-compound field reads as no entries, and a non-string
/// value is skipped (an invalid value for its property).
pub fn string_properties(tag: &Tag, key: &str) -> Vec<(String, String)> {
    match tag {
        Tag::Compound(map) => horizon_core::nbt::string_properties(map, key),
        _ => Vec::new(),
    }
}
/// The hash [`BlockRegistry`] indexes states by (fixed keys: the same in
/// every process).
fn state_key(state: &BlockState) -> u64 {
    named_state_key(
        &state.name,
        state
            .properties
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str())),
    )
}

fn named_state_key<'a>(name: &str, properties: impl Iterator<Item = (&'a str, &'a str)>) -> u64 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    for (key, value) in properties {
        key.hash(&mut hasher);
        value.hash(&mut hasher);
    }
    hasher.finish()
}
impl BlockRegistry {
    pub fn from_nbt(tag: &Tag) -> io::Result<Self> {
        if tag.get("DataVersion") != Some(&Tag::Int(DATA_VERSION)) {
            return Err(invalid("block registry DataVersion mismatch"));
        }
        let Some(Tag::List(entries)) = tag.get("states") else {
            return Err(invalid("missing registry states"));
        };
        let Some(Tag::Compound(defaults)) = tag.get("defaults") else {
            return Err(invalid("missing registry defaults"));
        };
        // Exact capacity: collecting through `Result` grows geometrically,
        // and the oversized buffer would sit beside the tree being read.
        let mut states = Vec::with_capacity(entries.len());
        for entry in entries {
            states.push(BlockState::from_nbt(entry)?);
        }
        let defaults = defaults
            .iter()
            .map(|(name, id)| {
                let name = name.to_string().map_err(|e| invalid(e.to_string()))?;
                let Tag::Int(id) = id else {
                    return Err(invalid("default state ID is not an int"));
                };
                Ok((name, i64::from(*id)))
            })
            .collect::<io::Result<_>>()?;
        Self::from_states(states, defaults, BTreeMap::new())
    }

    /// The registry of a resources `facts.json` (`{"states": [[..., ..., ...,
    /// ..., state], ...], "defaults": {name: id}}`), read as it streams: no
    /// JSON or NBT tree of the whole file is built. For a pack of 190,000
    /// states the two trees were several hundred megabytes at startup.
    pub fn from_facts_json(reader: impl io::Read) -> io::Result<Self> {
        Ok(Self::from_facts_json_with_flags(reader)?.0)
    }

    /// [`Self::from_facts_json`], with each state's `(air, fluid)` columns.
    pub fn from_facts_json_with_flags(
        reader: impl io::Read,
    ) -> io::Result<(Self, Vec<(bool, bool)>)> {
        let facts: facts::Facts =
            facts::with_shared_strings(|| serde_json::from_reader(io::BufReader::new(reader)))
                .map_err(|e| invalid(e.to_string()))?;
        Self::from_facts(facts)
    }

    /// [`Self::from_facts_json_with_flags`] over bytes already in memory.
    ///
    /// `serde_json` cannot borrow out of a reader, so `from_reader` copies
    /// every string it parses; over one slice it borrows instead. The facts
    /// are about 10 MB and sit at the head of the start, before anything
    /// else in the core bundle can begin, so the difference is on the
    /// critical path.
    pub fn from_facts_json_bytes(bytes: &[u8]) -> io::Result<(Self, Vec<(bool, bool)>)> {
        let facts: facts::Facts = facts::with_shared_strings(|| serde_json::from_slice(bytes))
            .map_err(|e| invalid(e.to_string()))?;
        Self::from_facts(facts)
    }

    fn from_facts(facts: facts::Facts) -> io::Result<(Self, Vec<(bool, bool)>)> {
        let flags = facts.states.iter().map(|r| (r.air, r.fluid)).collect();
        let states = facts.states.into_iter().map(|r| r.state).collect();
        Ok((
            Self::from_states(states, facts.defaults, facts.templates)?,
            flags,
        ))
    }

    fn from_states(
        states: Vec<BlockState>,
        defaults: BTreeMap<String, i64>,
        templates: BTreeMap<String, String>,
    ) -> io::Result<Self> {
        if states.is_empty() || states.len() > i32::MAX as usize {
            return Err(invalid("invalid registry size"));
        }
        let mut result = data::Data {
            states: Vec::with_capacity(states.len()),
            ids: HashMap::with_capacity(states.len()),
            collided: BTreeMap::new(),
            defaults: BTreeMap::new(),
            templates,
        };
        // The states' property names and values: a few hundred strings, shared.
        let mut strings = crate::block_state_properties::SharedStrings::default();
        for (i, mut state) in states.into_iter().enumerate() {
            state.properties.share(&mut strings);
            // One hash for the duplicate check and the index insert (the
            // check mirrors `Data::id` over the states indexed so far).
            let key = state_key(&state);
            let duplicate = match result.ids.get(&key) {
                Some(&existing) if result.states[existing as usize] == state => true,
                _ => result.collided.contains_key(&state),
            };
            if duplicate {
                return Err(invalid("duplicate block registry state"));
            }
            match result.ids.entry(key) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(i as u32);
                }
                std::collections::hash_map::Entry::Occupied(_) => {
                    result
                        .collided
                        .insert(state.clone(), BlockStateId(i as u32));
                }
            }
            result.states.push(state);
        }
        for (name, id) in defaults {
            if id < 0
                || id > i64::from(i32::MAX)
                || result
                    .states
                    .get(id as usize)
                    .is_none_or(|s| s.name != name)
            {
                return Err(invalid("invalid default block state ID"));
            }
            result.defaults.insert(name, BlockStateId(id as u32));
        }
        // Every default was checked above against the state at its id, so
        // defaults are already a subset of the state names; requiring every
        // state name to be a default key makes the two sets equal, with no
        // temporary set of every name.
        if result
            .states
            .iter()
            .any(|s| !result.defaults.contains_key(&s.name))
        {
            return Err(invalid("registry is missing block defaults"));
        }
        Ok(Self::from_data(std::sync::Arc::new(result)))
    }
    fn from_data(data: std::sync::Arc<data::Data>) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("block registry generations exhausted");
        Self(std::sync::Arc::new(RegistryInstallation {
            id,
            data,
            mod_worker_resource: std::sync::OnceLock::new(),
            code_block_owners: std::sync::OnceLock::new(),
            structure_block_entity_transform: std::sync::OnceLock::new(),
            saved_states: Default::default(),
            saved_state_bytes: Default::default(),
        }))
    }
    /// Whether bindings may share installation-specific worker resources, not just numeric ids.
    pub fn same_installation(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
    /// A process-local stamp for caches that must not confuse two installations.
    pub fn installation_id(&self) -> usize {
        self.0.id
    }
    /// An identity for caching derived data from this immutable numeric state table.
    pub fn state_table_identity(&self) -> std::sync::Weak<dyn Send + Sync> {
        std::sync::Arc::downgrade(&self.data) as std::sync::Weak<dyn Send + Sync>
    }

    /// The vanilla block whose class `name` has: a mod block's template, else `name` itself.
    pub fn template<'a>(&'a self, name: &'a str) -> &'a str {
        self.data.templates.get(name).map_or(name, String::as_str)
    }
    pub fn len(&self) -> usize {
        self.data.states.len()
    }
    pub fn is_empty(&self) -> bool {
        self.data.states.is_empty()
    }
    pub fn state(&self, id: BlockStateId) -> Option<&BlockState> {
        self.data.states.get(id.0 as usize)
    }
    pub fn id(&self, state: &BlockState) -> Option<BlockStateId> {
        self.data.id(state)
    }
    /// Look up an exact state by name and all properties in name order, without copying them.
    pub fn id_by_properties(
        &self,
        name: &str,
        properties: &[(&str, &str)],
    ) -> Option<BlockStateId> {
        self.data.id_by_properties(name, properties)
    }

    /// The id a saved palette entry resolves to, with `decode_column`'s rules:
    /// a missing, unknown or invalid property keeps the block's default for
    /// just that property, and an entry with no readable known block name is
    /// air (`None`). Memoized by the entry's own NBT, so a repeated state
    /// costs one hash of its name and properties and one comparison, with no
    /// `String`, no `Debug` and no UTF-16 decoding.
    ///
    /// Equal entries always resolve alike; entries the old parsed-state cache
    /// would have merged but that differ in NBT (an ignored extra key, or two
    /// spellings of one string) simply get their own entries with the same id.
    pub fn saved_state_id(&self, tag: &Tag) -> Option<BlockStateId> {
        let cacheable = cacheable_saved_state(tag);
        // A cached miss is asked again while ids are replaced (`replaced_ids`): the cache
        // outlives the world whose table answered it.
        if cacheable
            && let Some(hit) = self.saved_states.get(tag)
            && (hit.is_some() || !crate::replaced_ids::any())
        {
            return hit;
        }
        let id = self.tolerant_state_id_from_nbt(tag);
        // Nor is a block read in another's place kept: the next world may not replace it.
        if cacheable && id.is_none_or(|id| self.saved_as(tag, id)) {
            self.saved_states.insert(tag, id);
        }
        id
    }
    /// [`Self::saved_state_id`] of a palette entry still in its file: `payload` is the list
    /// element's ([`nbt::Cursor::bytes`](horizon_core::nbt::Cursor::bytes)), `id` its tag type.
    /// An entry seen before is found by its bytes, without making its tag.
    pub fn saved_state_id_from(
        &self,
        payload: &[u8],
        id: u8,
        limits: horizon_core::nbt::Limits,
    ) -> Result<Option<BlockStateId>, horizon_core::nbt::Error> {
        // No string this short has the bytes of a compound: it starts with the 0 of its length, a
        // compound with the type of its first entry or, when empty, a 0 and nothing else.
        let keyed = matches!(id, 8 | 10) && payload.len() <= 255;
        if keyed && let Some(Some(hit)) = self.saved_state_bytes.get(payload) {
            return Ok(Some(hit));
        }
        let tag = horizon_core::nbt::Cursor::payload(payload, limits).element(id, 0)?;
        let state = self.saved_state_id(&tag);
        // Only what `saved_state_id` retains too, and no miss.
        if keyed
            && cacheable_saved_state(&tag)
            && let Some(found) = state
            && self.saved_as(&tag, found)
        {
            self.saved_state_bytes.insert(payload, state);
        }
        Ok(state)
    }
    /// Whether `tag` names the block of `id` itself, not one read in its place.
    fn saved_as(&self, tag: &Tag, id: BlockStateId) -> bool {
        let name = match tag {
            Tag::String(name) => Some(name),
            _ => match tag.get("id") {
                Some(Tag::String(name)) => Some(name),
                _ => None,
            },
        };
        name.zip(self.state(id))
            .is_some_and(|(name, state)| name.0.iter().copied().eq(state.name.encode_utf16()))
    }
    pub fn default_state(&self, name: &str) -> Option<BlockStateId> {
        self.data.defaults.get(name).copied()
    }
    /// Every registered block id (`minecraft:stone`, ...).
    pub fn block_names(&self) -> impl Iterator<Item = &str> {
        self.data.defaults.keys().map(String::as_str)
    }

    /// Resolve `name` with a supplied property set the way vanilla 26.3's
    /// tolerant block-state readers do (`NbtUtils.readBlockState` and
    /// `BlockState.CODEC`): start from the block's default state, apply each
    /// supplied property whose value the block accepts, and keep the current
    /// value for a property whose value it does not. Missing properties keep
    /// their defaults and unknown property keys are ignored, so valid
    /// properties survive alongside missing, unknown and invalid ones. An
    /// unknown block name is `None`.
    ///
    /// Allocation-light: the candidate is the default state's borrowed
    /// property pairs, each supplied value validated by one exact lookup
    /// against the combination built so far, never a cloned state. The exact
    /// lookup is skipped for a complete supplied set already in registry
    /// order, which hits in one step.
    pub fn tolerant_state_id(
        &self,
        name: &str,
        properties: &[(&str, &str)],
    ) -> Option<BlockStateId> {
        let Some(default) = self.default_state(name) else {
            // A removed mod's block with a vanilla one to read it as (`replaced_ids`).
            let replacement = crate::replaced_ids::block(name)?;
            self.default_state(&replacement)?;
            return self.tolerant_state_id(&replacement, properties);
        };
        let default_state = self.state(default)?;
        if default_state.properties.is_empty() {
            return Some(default);
        }
        if properties.len() == default_state.properties.len()
            && properties
                .iter()
                .zip(default_state.properties.iter())
                .all(|(supplied, known)| supplied.0 == known.0.as_str())
            && let Some(id) = self.id_by_properties(name, properties)
        {
            return Some(id);
        }
        let mut candidate: Vec<(&str, &str)> = default_state
            .properties
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        for &(key, value) in properties {
            let Some(slot) = candidate.iter().position(|(known, _)| *known == key) else {
                continue;
            };
            if candidate[slot].1 == value {
                continue;
            }
            let previous = candidate[slot].1;
            candidate[slot].1 = value;
            if self.id_by_properties(name, &candidate).is_none() {
                // Invalid value: keep the value already resolved for this
                // property (the default, or an earlier valid supplied one).
                candidate[slot].1 = previous;
            }
        }
        self.id_by_properties(name, &candidate).or(Some(default))
    }

    /// [`Self::tolerant_state_id`] over a saved modern entry: a bare block
    /// name, or `{id, properties}`. A non-string property value is an invalid
    /// value and skips its property; a `properties` that is not a compound
    /// reads as no properties. An entry with no readable `id` is `None`.
    pub fn tolerant_state_id_from_nbt(&self, tag: &Tag) -> Option<BlockStateId> {
        let (name, properties) = match tag {
            Tag::String(name) => (name.to_string_lossy(), Vec::new()),
            _ => {
                let Tag::String(name) = tag.get("id")? else {
                    return None;
                };
                let properties = string_properties(tag, "properties");
                (name.to_string_lossy(), properties)
            }
        };
        let properties: Vec<(&str, &str)> = properties
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        self.tolerant_state_id(&name, &properties)
    }

    /// The values `property` takes on `block`, in `Property.getPossibleValues`
    /// order. The state list is in `StateDefinition` order (properties sorted
    /// by name, values in their own order), so a value's first appearance is
    /// that order.
    pub fn property_values(&self, block: &str, property: &str) -> Vec<&str> {
        let mut values: Vec<&str> = Vec::new();
        for state in self
            .data
            .states
            .iter()
            .filter(|state| state.name.as_str() == block)
        {
            if let Some(value) = state.properties.get(property) {
                let value = value.as_str();
                if !values.contains(&value) {
                    values.push(value);
                }
            }
        }
        values
    }

    /// Resolve a saved descriptor, supplying omitted default properties. Unlike
    /// vanilla's lenient logging paths, invalid properties return a typed error.
    pub fn resolve(&self, descriptor: &BlockState) -> io::Result<BlockStateId> {
        let default = self
            .default_state(&descriptor.name)
            .ok_or_else(|| invalid("unknown block name"))?;
        let default = self.state(default).unwrap();
        for key in descriptor.properties.keys() {
            if !default.properties.contains_key(key) {
                return Err(invalid("unknown block property"));
            }
        }
        // The default's pairs with the descriptor's supplied values borrowed in: no
        // clone of the default state (name, map and per-property strings) per entry.
        let properties: Vec<(&str, &str)> = default
            .properties
            .iter()
            .map(|(key, value)| {
                (
                    key.as_str(),
                    descriptor
                        .properties
                        .get(key)
                        .map_or(value.as_str(), String::as_str),
                )
            })
            .collect();
        self.id_by_properties(&descriptor.name, &properties)
            .ok_or_else(|| invalid("invalid block property value"))
    }
}

/// A per-state table (`occlusion.nbt`, `cached-collision.nbt`, ...) whose
/// `states` list, the identity of every state it describes in id order, has
/// been checked against `registry`.
#[derive(Clone, Copy)]
pub struct BlockTable<'t, 'r> {
    tag: &'t Tag,
    registry: &'r BlockRegistry,
    /// How many levels, from this one down, [`BlockTableFile::read`] checked
    /// while reading: their `states` lists are kept empty in the tree.
    read_checked: u8,
}
impl<'t, 'r> BlockTable<'t, 'r> {
    /// Checks that `tag`'s `states` names the registry's states in id order.
    pub fn check(tag: &'t Tag, registry: &'r BlockRegistry, what: &str) -> io::Result<Self> {
        Self {
            tag,
            registry,
            read_checked: 0,
        }
        .checked(what)
    }
    fn checked(self, what: &str) -> io::Result<Self> {
        let Some(Tag::List(states)) = self.tag.get("states") else {
            return Err(invalid(format!("missing {what} state identities")));
        };
        if self.read_checked == 0 {
            if states.len() != self.registry.len() {
                return Err(invalid(format!("{what} registry size mismatch")));
            }
            for (id, state) in states.iter().enumerate() {
                if self.registry.state(BlockStateId(id as u32))
                    != Some(&BlockState::from_nbt(state)?)
                {
                    return Err(invalid(format!("{what} state identities differ")));
                }
            }
        }
        Ok(self)
    }
    /// The table nested under `key` (`block-properties.nbt`'s `occlusion`),
    /// with its own `states`, checked the same way.
    pub fn nested(&self, key: &str, what: &str) -> io::Result<Self> {
        Self {
            tag: self
                .tag
                .get(key)
                .ok_or_else(|| invalid(format!("missing {what}")))?,
            registry: self.registry,
            read_checked: self.read_checked.saturating_sub(1),
        }
        .checked(what)
    }
    pub fn tag(&self) -> &'t Tag {
        self.tag
    }
    pub fn get(&self, key: &str) -> Option<&'t Tag> {
        self.tag.get(key)
    }
    pub fn registry(&self) -> &'r BlockRegistry {
        self.registry
    }
}

/// Whether `payload`, a compound's, is `state` spelled the way [`BlockState::to_nbt`] writes
/// it: its `id`, its `properties` if it has any, in any order, and nothing else. `false` for
/// any other spelling, which may still read as `state`.
fn spells_state(payload: &[u8], state: &BlockState) -> bool {
    fn string<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
        let (len, after) = rest.split_first_chunk::<2>()?;
        let (text, after) = after.split_at_checked(usize::from(u16::from_be_bytes(*len)))?;
        *rest = after;
        // Past ASCII, and at NUL, modified UTF-8 differs from a `String`'s bytes.
        (text.is_ascii() && !text.contains(&0)).then_some(text)
    }
    /// Reads the properties up to the compound's end.
    fn properties(rest: &mut &[u8], state: &BlockState) -> Option<bool> {
        let mut seen = 0u64;
        loop {
            let (&kind, after) = rest.split_first()?;
            *rest = after;
            if kind == 0 {
                return Some(seen.count_ones() as usize == state.properties.len());
            }
            let (key, value) = (string(rest)?, (kind == 8).then(|| string(rest))??);
            let at = state
                .properties
                .iter()
                .position(|(k, v)| k.as_bytes() == key && v.as_bytes() == value)?;
            let bit = 1u64.checked_shl(at as u32)?;
            if seen & bit != 0 {
                return Some(false);
            }
            seen |= bit;
        }
    }
    fn read(mut rest: &[u8], state: &BlockState) -> Option<bool> {
        let (mut named, mut listed) = (false, false);
        loop {
            let (&kind, after) = rest.split_first()?;
            rest = after;
            if kind == 0 {
                return Some(rest.is_empty() && named && (listed || state.properties.is_empty()));
            }
            match (kind, string(&mut rest)?) {
                (8, b"id") if !named => {
                    named = string(&mut rest)? == state.name.as_bytes();
                    if !named {
                        return Some(false);
                    }
                }
                (10, b"properties") if !listed => {
                    listed = properties(&mut rest, state)?;
                    if !listed {
                        return Some(false);
                    }
                }
                _ => return Some(false),
            }
        }
    }
    read(payload, state).unwrap_or(false)
}

/// A per-state table read from its file with its state identities checked
/// while reading, so they never exist as a tree: for 190,000 states (a big
/// modpack) that tree took 300-600 MB per table.
pub struct BlockTableFile<'r> {
    tag: Tag,
    registry: &'r BlockRegistry,
}
impl<'r> BlockTableFile<'r> {
    /// [`Self::read`] of the file at `path`.
    pub fn open(path: &std::path::Path, registry: &'r BlockRegistry) -> io::Result<Self> {
        let bytes = std::fs::read(path)?;
        Self::read(&bytes, registry).map_err(|e| invalid(format!("{}: {e}", path.display())))
    }
    /// Reads `bytes`, checking every `states` list of the root compound and
    /// of the compounds directly under it against `registry`.
    pub fn read(bytes: &[u8], registry: &'r BlockRegistry) -> io::Result<Self> {
        let mut visit = |states: &mut horizon_core::nbt::ListElements<'_, '_, '_>| {
            if states.len() != registry.len() {
                return Err(states.error("table registry size mismatch"));
            }
            let mut id = 0u32;
            loop {
                if let Some(state) = registry.state(BlockStateId(id))
                    && states.skip_if(|kind, payload| kind == 10 && spells_state(payload, state))
                {
                    id += 1;
                    continue;
                }
                let Some(tag) = states.next_element()? else {
                    break;
                };
                let state =
                    BlockState::from_nbt(&tag).map_err(|_| states.error("invalid table state"))?;
                if registry.state(BlockStateId(id)) != Some(&state) {
                    return Err(states.error("table state identities differ"));
                }
                id += 1;
            }
            Ok(())
        };
        let (named, _) = horizon_core::nbt::read_named_streaming(
            bytes,
            horizon_core::nbt::Limits::tables(),
            "states",
            &mut visit,
        )
        .map_err(|e| invalid(e.to_string()))?;
        Ok(Self {
            tag: named.tag,
            registry,
        })
    }
    /// The table, checked (`what` names it in errors).
    pub fn table(&self, what: &str) -> io::Result<BlockTable<'_, 'r>> {
        BlockTable {
            tag: &self.tag,
            registry: self.registry,
            read_checked: 2,
        }
        .checked(what)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::{Compound, JavaString};

    /// The whole pack (`HORIZON_TEST_RESOURCES`: a prepared resource root):
    /// every state the registry holds, from `facts.json` and from the
    /// registry snapshot, has the name and the properties `facts.json` lists
    /// for it, as an independent parse of the file reads them.
    #[test]
    #[ignore = "daily"]
    fn every_state_of_the_pack_reads_the_properties_of_facts_json() {
        let root = std::path::PathBuf::from(
            std::env::var("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES"),
        );
        let bytes = std::fs::read(root.join("facts.json")).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let rows = json["states"].as_array().unwrap();
        let check = |registry: &BlockRegistry| {
            assert_eq!(registry.len(), rows.len());
            for (i, row) in rows.iter().enumerate() {
                let state = registry.state(BlockStateId(i as u32)).unwrap();
                let wanted = &row[4];
                let (name, properties) = match wanted {
                    serde_json::Value::String(name) => (name.as_str(), BTreeMap::new()),
                    _ => (
                        wanted["id"].as_str().unwrap(),
                        wanted["properties"]
                            .as_object()
                            .map(|map| {
                                map.iter()
                                    .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
                                    .collect()
                            })
                            .unwrap_or_default(),
                    ),
                };
                assert_eq!(state.name, name, "state {i}");
                assert_eq!(state.properties.len(), properties.len(), "state {i}");
                assert!(state.properties.iter().eq(properties.iter()), "state {i}");
                assert_eq!(registry.id(state), Some(BlockStateId(i as u32)));
            }
        };
        let (from_json, _) = crate::level::data::load_registry_with_flags(&root).unwrap();
        check(&from_json);
    }

    fn state(name: &str, properties: &[(&str, &str)]) -> Tag {
        let mut map = Compound::new();
        map.insert(JavaString::from("id"), Tag::String(name.into()));
        if !properties.is_empty() {
            let mut props = Compound::new();
            for (key, value) in properties {
                props.insert(JavaString::from(*key), Tag::String((*value).into()));
            }
            map.insert(JavaString::from("properties"), Tag::Compound(props));
        }
        Tag::Compound(map)
    }

    /// A registry with a defaulted block, a block with one property and one
    /// with two.
    fn registry() -> BlockRegistry {
        let states = [
            state("minecraft:air", &[]),
            state("minecraft:stone", &[]),
            state("test:log", &[("axis", "x")]),
            state("test:log", &[("axis", "y")]),
            state("test:log", &[("axis", "z")]),
            state("test:door", &[("facing", "north"), ("open", "false")]),
            state("test:door", &[("facing", "east"), ("open", "false")]),
            state("test:door", &[("facing", "north"), ("open", "true")]),
        ];
        let defaults = [
            ("minecraft:air", 0),
            ("minecraft:stone", 1),
            ("test:log", 3),
            ("test:door", 5),
        ];
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states.into())),
            (
                "defaults",
                Tag::compound(defaults.into_iter().map(|(name, id)| (name, Tag::Int(id)))),
            ),
        ]))
        .unwrap()
    }

    /// A table's bytes with `last` in place of its last state, `test:door`
    /// facing north and open: the payload of a compound, without its end.
    fn table_ending_in(last: &[u8]) -> Vec<u8> {
        let registry = registry();
        let mut bytes = vec![10, 0, 0, 9, 0, 6];
        bytes.extend(b"states");
        bytes.push(10);
        bytes.extend((registry.len() as i32).to_be_bytes());
        for id in 0..registry.len() as u32 - 1 {
            let state = registry.state(BlockStateId(id)).unwrap();
            bytes.extend(field(8, "id", &text(&state.name)));
            if !state.properties.is_empty() {
                let properties: Vec<u8> = state
                    .properties
                    .iter()
                    .flat_map(|(k, v)| field(8, k, &text(v)))
                    .collect();
                bytes.extend(field(10, "properties", &properties));
                bytes.push(0);
            }
            bytes.push(0);
        }
        bytes.extend(last);
        bytes.extend([0, 0]);
        bytes
    }
    fn text(text: &str) -> Vec<u8> {
        [&(text.len() as u16).to_be_bytes(), text.as_bytes()].concat()
    }
    fn field(kind: u8, name: &str, payload: &[u8]) -> Vec<u8> {
        [&[kind], &text(name)[..], payload].concat()
    }

    #[test]
    fn a_table_accepts_every_spelling_of_its_states_and_no_other_state() {
        let registry = registry();
        let id = || field(8, "id", &text("test:door"));
        let property = |key: &str, value: &str| field(8, key, &text(value));
        let door = |properties: &[Vec<u8>]| {
            let list = field(10, "properties", &properties.concat());
            [id(), list, vec![0]].concat()
        };
        let (north, open) = (property("facing", "north"), property("open", "true"));
        let extra = field(3, "extra", &7i32.to_be_bytes());
        let read = |last: &[u8]| {
            BlockTableFile::read(&table_ending_in(last), &registry)
                .and_then(|file| file.table("test").map(|_| ()))
        };
        for (case, last) in [
            ("as written", door(&[north.clone(), open.clone()])),
            ("another order", door(&[open.clone(), north.clone()])),
            (
                "an ignored key",
                [door(&[north.clone(), open.clone()]), extra].concat(),
            ),
            (
                "the last of two values",
                door(&[property("open", "false"), north.clone(), open.clone()]),
            ),
        ] {
            assert!(read(&last).is_ok(), "{case}: {:?}", read(&last));
        }
        for (case, last) in [
            (
                "another value",
                door(&[north.clone(), property("open", "false")]),
            ),
            ("one property twice", door(&[north.clone(), north.clone()])),
            ("a property missing", door(std::slice::from_ref(&north))),
            ("no properties", id()),
            (
                "one property more",
                door(&[north.clone(), open.clone(), property("lit", "true")]),
            ),
            (
                "no id",
                field(10, "properties", &[&north[..], &open, &[0]].concat()),
            ),
            (
                "another block",
                [
                    field(8, "id", &text("test:gate")),
                    field(10, "properties", &[&north[..], &open, &[0]].concat()),
                ]
                .concat(),
            ),
        ] {
            assert!(read(&last).is_err(), "{case}");
        }
    }

    fn materialized(name: &str, properties: &[(&str, Tag)]) -> Tag {
        let mut map = Compound::new();
        map.insert(JavaString::from("id"), Tag::String(name.into()));
        if !properties.is_empty() {
            let mut props = Compound::new();
            for (key, value) in properties {
                props.insert(JavaString::from(*key), value.clone());
            }
            map.insert(JavaString::from("properties"), Tag::Compound(props));
        }
        Tag::Compound(map)
    }

    /// `decode_column`'s per-column cache and resolution, unchanged, as the
    /// reference the new path must agree with.
    fn old_state_id(
        registry: &BlockRegistry,
        tag: &Tag,
        cache: &mut HashMap<String, u32>,
        air: u32,
    ) -> u32 {
        let state = BlockState::from_nbt(tag).ok();
        let key = state
            .as_ref()
            .map(|s| format!("{}{:?}", s.name, s.properties))
            .unwrap_or_default();
        *cache.entry(key).or_insert_with(|| {
            state
                .and_then(|s| {
                    registry.id(&s).or_else(|| {
                        let default = registry.default_state(&s.name)?;
                        let mut full = registry.state(default)?.clone();
                        for (k, v) in &s.properties {
                            if full.properties.contains_key(k) {
                                full.properties.insert(k.clone(), v.clone());
                            }
                        }
                        registry.id(&full).or(Some(default))
                    })
                })
                .map_or(air, |id| id.0)
        })
    }

    #[test]
    fn saved_palette_entries_resolve_as_the_per_column_cache_did() {
        let registry = registry();
        let air = registry.default_state("minecraft:air").unwrap().0;
        let tags = [
            // Known states, with and without the properties they carry.
            state("minecraft:stone", &[]),
            Tag::String("minecraft:stone".into()),
            state("test:log", &[("axis", "z")]),
            state("test:log", &[]),
            state("test:door", &[("facing", "north"), ("open", "false")]),
            state("test:door", &[("open", "true"), ("facing", "north")]),
            state("test:door", &[("open", "true")]),
            state("test:door", &[("facing", "east")]),
            // Missing properties take the defaults, unknown names are ignored,
            // an unknown value falls back to the default state, and an entry
            // with an ignored extra key still has its own cache slot.
            state("test:log", &[("bogus", "x")]),
            state("test:log", &[("axis", "bogus")]),
            state("test:log", &[("axis", "")]),
            state("minecraft:stone", &[("bogus", "x")]),
            materialized("test:log", &[]),
            Tag::compound([
                ("id", Tag::String("minecraft:stone".into())),
                ("extra", Tag::Int(7)),
            ]),
            // Entries with no readable modern block id, which resolve to air.
            Tag::compound([("Name", Tag::String("minecraft:stone".into()))]),
            Tag::compound([("id", Tag::Int(1))]),
            Tag::String(JavaString(vec![0xd800])),
            Tag::Compound(Compound::new()),
            // An unknown block name.
            state("minecraft:nope", &[]),
        ];
        // The old cache was per column; the new one lives in the registry, so
        // repeat the whole palette (a column's worth of entries) three times.
        for round in 0..3 {
            let mut cache = HashMap::new();
            for (i, tag) in tags.iter().enumerate() {
                let new = registry.saved_state_id(tag).map_or(air, |id| id.0);
                let old = old_state_id(&registry, tag, &mut cache, air);
                assert_eq!(new, old, "round {round} entry {i}: {tag:?}");
            }
        }
        // A few ids stated independently of both implementations.
        let id = |tag: &Tag| registry.saved_state_id(tag).map_or(air, |id| id.0);
        assert_eq!(id(&state("minecraft:stone", &[])), 1);
        assert_eq!(id(&Tag::String("minecraft:stone".into())), 1);
        assert_eq!(id(&state("test:log", &[("axis", "z")])), 4);
        assert_eq!(id(&state("test:log", &[])), 3);
        assert_eq!(id(&state("test:log", &[("axis", "bogus")])), 3);
        assert_eq!(id(&state("test:door", &[("open", "true")])), 7);
        assert_eq!(id(&state("test:door", &[("facing", "east")])), 6);
        assert_eq!(id(&Tag::String(JavaString(vec![0xd800]))), air);
        // An invalid value keeps only its own property's default: the valid
        // `facing` still applies, `open` stays at its default `false`, and
        // the unknown key is ignored. A non-string value, and a
        // `properties` that is not a compound, behave the same way.
        assert_eq!(
            id(&state(
                "test:door",
                &[("facing", "east"), ("open", "bogus"), ("bogus", "x")],
            )),
            6
        );
        assert_eq!(id(&materialized("test:log", &[("axis", Tag::Int(5))])), 3);
        assert_eq!(
            id(&Tag::compound([
                ("id", Tag::String("test:log".into())),
                ("properties", Tag::String("axis=y".into())),
            ])),
            3
        );
    }
    #[test]
    fn tolerant_resolution_keeps_valid_siblings_of_invalid_properties() {
        let registry = registry();
        // Door states: 5 = north/false (default), 6 = east/false, 7 = north/true.
        assert_eq!(
            registry.tolerant_state_id(
                "test:door",
                &[("facing", "east"), ("open", "bogus"), ("bogus", "x")],
            ),
            Some(BlockStateId(6)),
        );
        // A missing property keeps its default while a valid sibling applies.
        assert_eq!(
            registry.tolerant_state_id("test:door", &[("open", "true")]),
            Some(BlockStateId(7)),
        );
        // An invalid repeat of a property keeps the earlier valid value.
        assert_eq!(
            registry.tolerant_state_id("test:door", &[("facing", "east"), ("facing", "bogus")]),
            Some(BlockStateId(6)),
        );
        assert_eq!(
            registry.tolerant_state_id("test:log", &[("axis", "bogus")]),
            Some(BlockStateId(3)),
        );
        assert_eq!(registry.tolerant_state_id("test:nope", &[]), None);
    }
    #[test]
    fn strict_resolve_supplies_defaults_and_rejects_bad_entries() {
        let registry = registry();
        let resolve = |name: &str, properties: &[(&str, &str)]| {
            let descriptor = BlockState::from_nbt(&state(name, properties)).unwrap();
            registry.resolve(&descriptor)
        };
        assert_eq!(resolve("minecraft:stone", &[]).unwrap(), BlockStateId(1));
        assert_eq!(resolve("test:log", &[]).unwrap(), BlockStateId(3));
        assert_eq!(
            resolve("test:log", &[("axis", "z")]).unwrap(),
            BlockStateId(4)
        );
        assert_eq!(
            resolve("test:door", &[("open", "true"), ("facing", "north")]).unwrap(),
            BlockStateId(7)
        );
        assert_eq!(
            resolve("test:door", &[("open", "true")]).unwrap(),
            BlockStateId(7)
        );
        assert!(
            resolve("minecraft:nope", &[])
                .unwrap_err()
                .to_string()
                .contains("unknown block name")
        );
        assert!(
            resolve("test:log", &[("bogus", "x")])
                .unwrap_err()
                .to_string()
                .contains("unknown block property")
        );
        assert!(
            resolve("test:log", &[("axis", "bogus")])
                .unwrap_err()
                .to_string()
                .contains("invalid block property value")
        );
    }

    /// A removed mod's saved state reads as the block named in its place, with the properties
    /// both have; the registry's cache keeps neither answer past the table that gave it.
    #[test]
    fn a_replaced_block_reads_as_its_replacement_only_while_installed() {
        let registry = registry();
        let saved = state("gone:log", &[("axis", "z"), ("extra", "1")]);
        assert_eq!(registry.saved_state_id(&saved), None);
        let table = [("gone:log".to_owned(), "test:log".to_owned())];
        crate::replaced_ids::set(table.into(), Default::default());
        assert_eq!(registry.saved_state_id(&saved), Some(BlockStateId(4)));
        crate::replaced_ids::set(Default::default(), Default::default());
        assert_eq!(registry.saved_state_id(&saved), None);
    }

    #[test]
    fn a_section_keeps_its_installation_alive_without_borrowing_the_loader() {
        let owner = registry();
        let worker = std::sync::Arc::new(String::from("loaded"));
        let weak = std::sync::Arc::downgrade(&worker);
        assert!(owner.mod_worker_resource.set(worker).is_ok());
        let section = crate::chunk::BlockSection::uniform(BlockStateId(0), &owner).unwrap();
        let cloned = owner.clone();
        drop(owner);
        assert!(section.registry().same_installation(&cloned));
        assert!(!section.registry().same_installation(&registry()));
        drop(cloned);
        let resource = section.registry().mod_worker_resource.get().unwrap();
        assert_eq!(resource.downcast_ref::<String>().unwrap(), "loaded");
        drop(section);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn saved_cache_is_bounded_and_registry_local_under_concurrency() {
        let registry = registry();
        // Retained entries answer for their own NBT only.
        for _ in 0..2 {
            for (axis, id) in [("x", 2), ("y", 3), ("z", 4)] {
                assert_eq!(
                    registry.saved_state_id(&state("test:log", &[("axis", axis)])),
                    Some(BlockStateId(id))
                );
            }
        }
        assert_eq!(registry.saved_states.len(), 3);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for i in 0..8300 {
                        let name = format!("unknown:{i}");
                        assert_eq!(registry.saved_state_id(&state(&name, &[])), None);
                    }
                    assert_eq!(
                        registry.saved_state_id(&state("test:log", &[])),
                        Some(BlockStateId(3))
                    );
                });
            }
        });
        assert!(registry.saved_states.len() <= 8192);
        assert!(SAVED_STATE_SLOTS.load(Ordering::Relaxed) <= 8192);
        let oversized = state(&"x".repeat(129), &[]);
        assert!(!cacheable_saved_state(&oversized));
        let other = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(vec![state("test:log", &[])])),
            ("defaults", Tag::compound([("test:log", Tag::Int(0))])),
        ]))
        .unwrap();
        assert_eq!(
            other.saved_state_id(&state("test:log", &[])),
            Some(BlockStateId(0))
        );
        drop(registry);
        // A finished game gives its budget back. A newly looked-up
        // missing state can now be retained by the surviving registry.
        let missing = state("test:absent", &[]);
        assert_eq!(other.saved_state_id(&missing), None);
        assert_eq!(other.saved_states.get(&missing), Some(None));
    }
}
