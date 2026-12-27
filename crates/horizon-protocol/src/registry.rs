//! Registry id tables. Built-in registries (items, entity types, menus, sound
//! events ...) have fixed network ids, read from the data generator's
//! registries report. Data-driven registries (dimension types, biomes, chat
//! types, damage types ...) are numbered in the order the server sends them
//! during configuration.
use crate::{
    Error, Result,
    packets::configuration::{RegistryData, UpdateTags},
};
use horizon_core::identifier::Identifier;
use horizon_core::nbt::{JavaString, Tag};
use std::{collections::HashMap, path::Path};

/// One registry: names by network id and the reverse lookup.
#[derive(Clone, Debug, Default)]
pub struct Ids {
    pub names: Vec<String>,
    pub ids: HashMap<String, i32>,
}
impl Ids {
    pub fn from_names(names: Vec<String>) -> Self {
        let ids = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.clone(), i as i32))
            .collect();
        Self { names, ids }
    }
    pub fn name(&self, id: i32) -> Option<&str> {
        usize::try_from(id)
            .ok()
            .and_then(|i| self.names.get(i))
            .map(String::as_str)
    }
    pub fn id(&self, name: &str) -> Option<i32> {
        self.ids.get(name).copied()
    }
}

/// The built-in registries from `registries.json` (`--reports`).
#[derive(Clone, Debug, Default)]
pub struct Builtin {
    pub registries: HashMap<String, Ids>,
}

/// The repair command shown when prepared resources are incomplete.
pub const PREPARE_COMMAND: &str = "horizon-prepare --prepare";
/// The names of both kinds of registry a connection knows: the built-in ones
/// first (as a hub's `SyncData::id` does), then those the server synced.
pub struct SyncedNames<'a> {
    pub builtin: &'a Builtin,
    pub dynamic: &'a Dynamic,
}
impl crate::item::Names for SyncedNames<'_> {
    fn name(&self, registry: &str, id: i32) -> Option<String> {
        self.builtin
            .get(registry)
            .and_then(|ids| ids.name(id))
            .or_else(|| self.dynamic.name(registry, id))
            .or_else(|| {
                (self.dynamic.custom_components && registry == "minecraft:data_component_type")
                    .then(|| crate::item::custom::name(id))
                    .flatten()
            })
            .map(str::to_owned)
    }
}

impl SyncedNames<'_> {
    /// The network id of `name` in `registry`, the reverse of `Names::name`: the built-in
    /// registries first, then those the server synced, then the custom data component types.
    /// None for an unknown registry or name. Compares the identifiers' parts in place: nothing is
    /// allocated, and a gap in a built-in report (an empty name) matches nothing.
    pub fn id(&self, registry: &Identifier, name: &Identifier) -> Option<i32> {
        let index = |i: usize| i32::try_from(i).ok();
        self.builtin
            .registries
            .iter()
            .find(|(r, _)| names(r, registry))
            .and_then(|(_, ids)| ids.names.iter().position(|n| names(n, name)))
            .and_then(index)
            .or_else(|| {
                self.dynamic
                    .registries
                    .iter()
                    .find(|(r, _)| names(r, registry))
                    .and_then(|(_, entries)| entries.iter().position(|(n, _)| names(n, name)))
                    .and_then(index)
            })
            .or_else(|| {
                (self.dynamic.custom_components && names("minecraft:data_component_type", registry))
                    .then(|| {
                        crate::item::custom::entries()
                            .find(|(_, n)| names(n, name))
                            .map(|(id, _)| id)
                    })
                    .flatten()
            })
    }
}

/// Whether the full id `text` (`namespace:path`) is `id`.
fn names(text: &str, id: &Identifier) -> bool {
    text.split_once(':') == Some((id.namespace(), id.path()))
}

impl Builtin {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::new(format!("{}: {e}", path.display())))?;
        Self::parse(&text)
    }
    pub fn parse(text: &str) -> Result<Self> {
        let json: serde_json::Value = serde_json::from_str(text)
            .map_err(|e| Error::new(format!("registries report: {e}")))?;
        let mut registries = HashMap::new();
        for (name, registry) in json
            .as_object()
            .ok_or_else(|| Error::new("registries report is not an object"))?
        {
            let Some(entries) = registry["entries"].as_object() else {
                continue;
            };
            let mut names = vec![String::new(); entries.len()];
            for (entry, value) in entries {
                let id = value["protocol_id"]
                    .as_u64()
                    .ok_or_else(|| Error::new(format!("{entry}: no protocol_id")))?
                    as usize;
                // No registry has a million entries; an id beyond that is
                // a crafted report, and resizing to it would allocate
                // gigabytes for one entry.
                if id > 1_000_000 {
                    return Err(Error::new(format!(
                        "{entry}: protocol_id {id} out of range"
                    )));
                }
                if id >= names.len() {
                    names.resize(id + 1, String::new());
                }
                if !names[id].is_empty() {
                    return Err(Error::new(format!("{entry}: duplicate protocol_id {id}")));
                }
                names[id] = entry.clone();
            }
            registries.insert(name.clone(), Ids::from_names(names));
        }
        Ok(Self { registries })
    }
    pub fn get(&self, registry: &str) -> Option<&Ids> {
        self.registries.get(registry)
    }
    /// Look for the report next to prepared resources, then in the data
    /// generator output of a development checkout.
    pub fn find(resources: &Path) -> Option<std::path::PathBuf> {
        let candidates = [
            resources.join("registries.json"),
            resources.join("../../datagen/out/reports/registries.json"),
            resources.join("../datagen/out/reports/registries.json"),
        ];
        candidates.into_iter().find(|p| p.is_file())
    }

    /// Find the built-in registry report or explain how to repair the prepared resources.
    pub fn require(resources: &Path) -> Result<std::path::PathBuf> {
        Self::find(resources).ok_or_else(|| {
            Error::new(
                format!(
                    "registries.json is missing from prepared resources. Prepare again in the launcher, or run: {PREPARE_COMMAND}"
                ),
            )
        })
    }
}

/// Registries synchronized during configuration, in arrival order.
#[derive(Clone, Debug, Default)]
pub struct Dynamic {
    pub registries: HashMap<String, Vec<(String, Option<Tag>)>>,
    /// The tags the server sent, by registry: each tag's entries by id.
    pub tags: HashMap<String, HashMap<String, Vec<i32>>>,
    /// The peer confirmed the native component registry identity.
    pub custom_components: bool,
    /// The `horizon:menu_extra` payload layout the peer serves: the revision its
    /// configuration query carried, 0 when it never asked (the legacy layout).
    pub menu_extra_revision: u8,
    /// The server sent the same both-side mod ids and versions during configuration.
    pub matching_mods: bool,
    /// Running [`Self::try_add`] accounting for `registries`, so a cap check
    /// costs the incoming packet, not everything kept so far. Maintained only
    /// by `add`/`try_add`; `counted` is false until the first call rebuilds the
    /// totals from the map (a `Dynamic` built by struct literal). Public only
    /// so those literals can use `..Default::default()`.
    #[doc(hidden)]
    pub entry_count: usize,
    #[doc(hidden)]
    pub entry_bytes: usize,
    #[doc(hidden)]
    pub counted: bool,
}
/// The most registries whose tags one connection keeps. Vanilla names well under a hundred; a
/// server naming more is not a registry list, and the bound keeps a hostile one from growing the
/// client's memory with every packet.
pub const MAX_TAG_REGISTRIES: usize = 512;
/// The most distinct data-driven registries one connection keeps (see
/// [`Dynamic::try_add`]). Vanilla synchronizes well under a dozen (dimension
/// types, biomes, chat and damage types, variants), and datapacks add a
/// handful more, so 512 is generous headroom that still bounds a hostile
/// server naming a new registry per packet.
pub const MAX_REGISTRIES: usize = 512;
/// The most entries across all kept registries. Vanilla's largest synchronized
/// registry (biomes) has dozens of entries; even a datapack-heavy server
/// syncing thousands stays far under this.
pub const MAX_REGISTRY_ENTRIES: usize = 65_536;
/// The most charged bytes of kept registries (names plus entry NBT, see
/// [`Dynamic::try_add`]). A vanilla configuration syncs well under a megabyte
/// of registry data; 32 MiB leaves ample room for datapack registries
/// while bounding what a hostile server can make the client retain.
pub const MAX_REGISTRY_BYTES: usize = 32 * 1024 * 1024;
/// Per-entry overhead charged on top of the entry name and its NBT heap: the
/// `(String, Option<Tag>)` slot in the vector.
const REGISTRY_ENTRY_OVERHEAD: usize = 32;

impl Dynamic {
    /// Retained heap charge for a frozen configuration snapshot built by
    /// [`Self::add`] and [`Self::add_tags`] with insertion/replacement only.
    ///
    /// All outer and nested hash tables must be fresh, with no erasure history.
    /// This method does not enforce that builder precondition on public fields.
    /// It charges conservative hash table storage plus actual owned string/vector
    /// capacities and recursive NBT allocations. It excludes inline `Dynamic`
    /// storage, a containing Arc header and allocator metadata. Builtin registries
    /// and other global caches are not traversed. This is not an allocator census.
    pub fn fresh_owned_heap_bytes(&self) -> usize {
        use crate::retained::{OwnedHeap, fresh_hash_table_bytes};
        let Self {
            registries,
            tags,
            custom_components: _,
            menu_extra_revision: _,
            matching_mods: _,
            entry_count: _,
            entry_bytes: _,
            counted: _,
        } = self;
        let registry_bytes = registries.iter().fold(
            fresh_hash_table_bytes::<(String, Vec<(String, Option<Tag>)>)>(registries.capacity()),
            |sum, (name, entries)| {
                sum.saturating_add(name.owned_heap_bytes())
                    .saturating_add(entries.owned_heap_bytes())
            },
        );
        tags.iter().fold(
            registry_bytes
                .saturating_add(
                    fresh_hash_table_bytes::<(String, HashMap<String, Vec<i32>>)>(tags.capacity()),
                ),
            |sum, (registry, entries)| {
                entries.iter().fold(
                    sum.saturating_add(registry.owned_heap_bytes())
                        .saturating_add(fresh_hash_table_bytes::<(String, Vec<i32>)>(
                            entries.capacity(),
                        )),
                    |sum, (name, ids)| {
                        sum.saturating_add(name.owned_heap_bytes())
                            .saturating_add(ids.owned_heap_bytes())
                    },
                )
            },
        )
    }

    /// A `ClientboundUpdateTagsPacket`: the registries it names replace their
    /// tags, the others keep theirs. A registry beyond [`MAX_TAG_REGISTRIES`] is dropped.
    pub fn add_tags(&mut self, packet: &UpdateTags) {
        for r in &packet.registries {
            if self.tags.len() >= MAX_TAG_REGISTRIES && !self.tags.contains_key(&r.registry) {
                continue;
            }
            let tags = r.tags.iter().map(|t| (t.name.clone(), t.ids.clone()));
            self.tags.insert(r.registry.clone(), tags.collect());
        }
    }
    /// The entries of a tag by id.
    pub fn tag(&self, registry: &str, tag: &str) -> Option<&[i32]> {
        self.tags.get(registry)?.get(tag).map(Vec::as_slice)
    }
    /// Charged bytes of one registry's entries: each entry name plus its
    /// NBT heap, with a fixed per-entry overhead for the vector slot.
    fn entries_charge<'a>(entries: impl Iterator<Item = (&'a str, &'a Option<Tag>)>) -> usize {
        use crate::retained::OwnedHeap;
        entries.fold(0usize, |sum, (name, data)| {
            sum.saturating_add(name.len().saturating_add(REGISTRY_ENTRY_OVERHEAD))
                .saturating_add(data.as_ref().map_or(0, OwnedHeap::owned_heap_bytes))
        })
    }
    /// Rebuilds the running totals from the map (a struct-literal `Dynamic`
    /// has none yet).
    fn recount(&mut self) {
        self.entry_count = self
            .registries
            .values()
            .map(Vec::len)
            .fold(0usize, usize::saturating_add);
        self.entry_bytes = self.registries.iter().fold(0usize, |sum, (name, entries)| {
            sum.saturating_add(name.len())
                .saturating_add(Self::entries_charge(
                    entries.iter().map(|(n, d)| (n.as_str(), d)),
                ))
        });
        self.counted = true;
    }
    /// Adds (or replaces) one synchronized registry, refusing past
    /// [`MAX_REGISTRIES`], [`MAX_REGISTRY_ENTRIES`] or
    /// [`MAX_REGISTRY_BYTES`] charged bytes (registry and entry names plus
    /// entry NBT heap). A refused packet changes nothing; replacing the
    /// registry with a smaller one is always allowed. The network path uses
    /// this to end the connection on a server past the caps. The kept data's
    /// whole numbers are ints (see `widen_numbers`).
    pub fn try_add(&mut self, packet: RegistryData) -> std::result::Result<(), String> {
        if !self.counted {
            self.recount();
        }
        let RegistryData {
            registry,
            mut entries,
        } = packet;
        let vanilla = registry.starts_with("minecraft:");
        for data in entries.iter_mut().filter_map(|e| e.data.as_mut()) {
            widen_numbers(data, false, vanilla);
        }
        let new_charge = Self::entries_charge(entries.iter().map(|e| (e.id.as_str(), &e.data)))
            .saturating_add(registry.len());
        let (old_len, old_charge) = match self.registries.get(&registry) {
            Some(old) => (
                old.len(),
                Self::entries_charge(old.iter().map(|(n, d)| (n.as_str(), d)))
                    .saturating_add(registry.len()),
            ),
            None => (0, 0),
        };
        if old_len == 0
            && !self.registries.contains_key(&registry)
            && self.registries.len() >= MAX_REGISTRIES
        {
            return Err(format!(
                "server synchronized more than {MAX_REGISTRIES} registries"
            ));
        }
        let total_entries = self
            .entry_count
            .saturating_sub(old_len)
            .saturating_add(entries.len());
        if total_entries > MAX_REGISTRY_ENTRIES {
            return Err(format!(
                "server synchronized more than {MAX_REGISTRY_ENTRIES} registry entries"
            ));
        }
        let total_bytes = self
            .entry_bytes
            .saturating_sub(old_charge)
            .saturating_add(new_charge);
        if total_bytes > MAX_REGISTRY_BYTES {
            return Err(format!(
                "server synchronized more than {MAX_REGISTRY_BYTES} bytes of registries"
            ));
        }
        self.entry_count = total_entries;
        self.entry_bytes = total_bytes;
        let entries = entries.into_iter().map(|e| (e.id, e.data)).collect();
        self.registries.insert(registry, entries);
        Ok(())
    }
    /// [`Self::try_add`] for callers with no connection to end: a packet past
    /// the caps is dropped, like a tag registry past [`MAX_TAG_REGISTRIES`].
    pub fn add(&mut self, packet: RegistryData) {
        let _ = self.try_add(packet);
    }
    pub fn name(&self, registry: &str, id: i32) -> Option<&str> {
        let i = usize::try_from(id).ok()?;
        self.registries
            .get(registry)?
            .get(i)
            .map(|(n, _)| n.as_str())
    }
    /// The id of an entry by name, the reverse of `name`. A registry has one
    /// entry per id, so the first match is the only one.
    pub fn id(&self, registry: &str, name: &str) -> Option<i32> {
        let list = self.registries.get(registry)?;
        list.iter().position(|(n, _)| n == name).map(|i| i as i32)
    }
    pub fn data(&self, registry: &str, id: i32) -> Option<&Tag> {
        let i = usize::try_from(id).ok()?;
        self.registries.get(registry)?.get(i)?.1.as_ref()
    }
    /// The data of entry `id` as the JSON a data pack writes it (see [`Self::dimension_json`]).
    pub fn entry_json(&self, registry: &str, id: i32) -> Option<serde_json::Value> {
        self.data(registry, id).map(tag_json)
    }
    pub fn len(&self, registry: &str) -> usize {
        self.registries.get(registry).map_or(0, Vec::len)
    }
    pub fn is_empty(&self) -> bool {
        self.registries.is_empty()
    }
    /// The synchronized dimension type `id` as the JSON a data pack writes it, with its name:
    /// what `DimensionFacts::patched` reads. None without data. A byte is a flag (every one the
    /// type has is), and a number with no fraction is an integer, as Horizon's server sends a
    /// pack's JSON numbers as doubles.
    pub fn dimension_json(&self, id: i32) -> Option<(String, serde_json::Value)> {
        let name = self.name("minecraft:dimension_type", id)?.to_owned();
        let tag = self.data("minecraft:dimension_type", id)?;
        Some((name, tag_json(tag)))
    }
    /// What `DimensionType.NETWORK_CODEC` refuses of the synchronized dimension types, among the
    /// fields [`Self::dimension`] reads: a missing one or one that is no number, and a height out
    /// of range. A client that went on would read the level's chunks wrong.
    pub fn check_dimensions(&self) -> std::result::Result<(), String> {
        for (name, data) in self
            .registries
            .get("minecraft:dimension_type")
            .into_iter()
            .flatten()
        {
            let Some(data) = data else { continue };
            let field = |key: &str| {
                let Tag::Compound(map) = data else {
                    return Err(format!("dimension_type {name}: not a compound"));
                };
                map.get(&JavaString::from(key))
                    .and_then(tag_number)
                    .ok_or_else(|| format!("dimension_type {name}: no number in {key}"))
            };
            for key in [
                "has_skylight",
                "has_ceiling",
                "ambient_light",
                "logical_height",
            ] {
                field(key)?;
            }
            let (min_y, height) = (field("min_y")? as i32, field("height")? as i32);
            if !DimensionType::valid_shape(min_y, height) {
                return Err(format!(
                    "dimension_type {name}: invalid min_y {min_y} and height {height}"
                ));
            }
        }
        Ok(())
    }
    /// The dimension type's vertical range and sky light, from its
    /// synchronized data or the vanilla defaults for known names.
    pub fn dimension(&self, id: i32) -> DimensionType {
        let name = self
            .name("minecraft:dimension_type", id)
            .unwrap_or("minecraft:overworld");
        let mut d = DimensionType::vanilla(name);
        if let Some(Tag::Compound(map)) = self.data("minecraft:dimension_type", id) {
            // Any numeric tag, as vanilla's codecs read them.
            let field = |k: &str| map.get(&JavaString::from(k)).and_then(tag_number);
            let int = |k: &str| field(k).map(|v| v as i32);
            let flag = |k: &str| field(k).map(|v| v != 0.0);
            if let Some(v) = int("min_y") {
                d.min_y = v;
            }
            if let Some(v) = int("height") {
                d.height = v;
            }
            if let Some(v) = int("logical_height") {
                d.logical_height = v;
            }
            // DimensionType's codec refuses a shape outside these; the client sizes
            // its columns and light from them, so keep the named type's own.
            if !DimensionType::valid_shape(d.min_y, d.height) {
                let vanilla = DimensionType::vanilla(name);
                d.min_y = vanilla.min_y;
                d.height = vanilla.height;
            }
            d.has_skylight = flag("has_skylight").unwrap_or(d.has_skylight);
            d.has_ceiling = flag("has_ceiling").unwrap_or(d.has_ceiling);
            d.ambient_light = field("ambient_light").map_or(d.ambient_light, |v| v as f32);
            // DimensionType.defaultClock: the world clock this level's day
            // time follows (absent in the Nether).
            d.default_clock = match map.get(&JavaString::from("default_clock")) {
                Some(Tag::String(s)) => Some(s.to_string_lossy()),
                Some(Tag::Compound(c)) => match c.get(&JavaString::from("id")) {
                    Some(Tag::String(s)) => Some(s.to_string_lossy()),
                    _ => d.default_clock,
                },
                _ => d.default_clock,
            };
        }
        d
    }
}
/// The fields of vanilla's synchronized registries that hold numbers and never a boolean,
/// sorted. The numbers of a list count as the list's field.
const NUMBER_FIELDS: &[&str] = &[
    "added",
    "ambient_light",
    "amount",
    "anvil_cost",
    "base",
    "base_amplitude",
    "base_octave",
    "block_search_extent",
    "button_width",
    "chance",
    "charge",
    "columns",
    "comparator_output",
    "coordinate_scale",
    "count",
    "cubic_bezier",
    "direction",
    "downfall",
    "duration",
    "energy_budget",
    "exhaustion",
    "factor",
    "fuse",
    "height",
    "high_chance",
    "horizontal_power",
    "item_damage_per_use",
    "length_in_seconds",
    "logical_height",
    "max",
    "max_amplifier",
    "max_damage",
    "max_delay",
    "max_exclusive",
    "max_inclusive",
    "max_level",
    "max_ticks",
    "min",
    "min_amplifier",
    "min_damage",
    "min_delay",
    "min_duration",
    "min_inclusive",
    "min_y",
    "monster_spawn_block_light_limit",
    "monster_spawn_light_level",
    "movement_scale",
    "offset",
    "per_level_above_first",
    "period_ticks",
    "pitch",
    "plateau",
    "power",
    "priority",
    "probability",
    "push_sound_cooldown",
    "push_sound_impulse_threshold",
    "radius",
    "range",
    "scale",
    "seed",
    "setup_ticks",
    "slow_scale",
    "speed",
    "temperature",
    "threshold",
    "tick_chance",
    "tick_delay",
    "ticks",
    "uncertainty",
    "use_duration",
    "values",
    "variety",
    "vertical_power",
    "volume",
    "weight",
    "width",
];
/// The boolean fields of vanilla's dimension types and biomes, which a number can hold too.
const FLAG_FIELDS: &[&str] = &[
    "has_ceiling",
    "has_ender_dragon_fight",
    "has_fixed_time",
    "has_precipitation",
    "has_skylight",
];
/// `NbtOps.getNumberValue`: the number in any numeric tag.
pub fn tag_number(tag: &Tag) -> Option<f64> {
    Some(match *tag {
        Tag::Byte(v) => f64::from(v),
        Tag::Short(v) => f64::from(v),
        Tag::Int(v) => f64::from(v),
        Tag::Long(v) => v as f64,
        Tag::Float(v) => f64::from(f32::from_bits(v)),
        Tag::Double(v) => f64::from_bits(v),
        _ => return None,
    })
}
/// `NbtOps.getBooleanValue`, as the byte the readers of [`Dynamic`]'s data take for a boolean.
pub fn to_flag(tag: &mut Tag) {
    if let Some(v) = tag_number(tag) {
        *tag = Tag::Byte(i8::from(v != 0.0));
    }
}
/// Turns the bytes and shorts of a registry entry that are numbers into ints. Vanilla's codecs
/// read a number from any numeric tag (`NbtOps.getNumberValue`), and some limbo servers send
/// each whole number in the smallest one that holds it, while the readers of [`Dynamic`]'s data
/// take a byte for a boolean, all that vanilla's own encoder writes as one. So a byte is a
/// number if it is neither 0 nor 1, or if its field in a `vanilla` registry always holds one. The
/// client settles the environment attributes' values first, by the attribute's type.
fn widen_numbers(tag: &mut Tag, number: bool, vanilla: bool) {
    match tag {
        Tag::Byte(v) if number || !matches!(*v, 0 | 1) => *tag = Tag::Int(i32::from(*v)),
        Tag::Short(v) => *tag = Tag::Int(i32::from(*v)),
        Tag::List(items) => {
            for item in items {
                widen_numbers(item, number, vanilla);
            }
        }
        Tag::Compound(map) => {
            for (key, value) in map {
                if vanilla && FLAG_FIELDS.iter().any(|&flag| *key == flag.into()) {
                    to_flag(value);
                    continue;
                }
                let field = match value {
                    // `Timeline.timeMarkers`: a marker is its ticks, or a compound with them.
                    Tag::Compound(markers) if vanilla && *key == "time_markers".into() => {
                        for marker in markers.values_mut() {
                            widen_numbers(marker, true, vanilla);
                        }
                        continue;
                    }
                    Tag::Byte(_) | Tag::List(_) if vanilla => {
                        let key = key.to_string_lossy();
                        NUMBER_FIELDS.binary_search(&key.as_str()).is_ok()
                    }
                    _ => false,
                };
                widen_numbers(value, field, vanilla);
            }
        }
        _ => {}
    }
}
/// A dimension type's tag as JSON (see `Dynamic::dimension_json`).
fn tag_json(tag: &Tag) -> serde_json::Value {
    use serde_json::{Number, Value};
    let number = |v: f64| {
        if v.fract() == 0.0 && v.abs() < 9e15 {
            Value::from(v as i64)
        } else {
            Number::from_f64(v).map_or(Value::Null, Value::Number)
        }
    };
    match tag {
        Tag::End => Value::Null,
        Tag::Byte(v) => Value::Bool(*v != 0),
        Tag::Short(v) => Value::from(*v),
        Tag::Int(v) => Value::from(*v),
        Tag::Long(v) => Value::from(*v),
        Tag::Float(v) => number(f64::from(f32::from_bits(*v))),
        Tag::Double(v) => number(f64::from_bits(*v)),
        Tag::String(s) => Value::String(s.to_string_lossy()),
        Tag::List(items) => Value::Array(items.iter().map(tag_json).collect()),
        Tag::Compound(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.to_string_lossy(), tag_json(v)))
                .collect(),
        ),
        Tag::ByteArray(v) => Value::Array(v.iter().map(|b| Value::from(*b)).collect()),
        Tag::IntArray(v) => Value::Array(v.iter().map(|n| Value::from(*n)).collect()),
        Tag::LongArray(v) => Value::Array(v.iter().map(|n| Value::from(*n)).collect()),
    }
}

/// The parts of a DimensionType the client needs for chunk layout.
#[derive(Clone, Debug, PartialEq)]
pub struct DimensionType {
    pub name: String,
    pub min_y: i32,
    pub height: i32,
    pub logical_height: i32,
    pub has_skylight: bool,
    /// `DimensionType.hasCeiling`: weather, spawning and maps read it.
    pub has_ceiling: bool,
    /// `DimensionType.ambientLight`: the light every block gets, whatever its light level.
    pub ambient_light: f32,
    /// `DimensionType.defaultClock`: the `minecraft:world_clock` this level
    /// samples for day time (`None` in the Nether).
    pub default_clock: Option<String>,
}
impl DimensionType {
    /// `DimensionType.MIN_Y`, `MAX_Y` and `MIN_HEIGHT`: a type's `min_y` and
    /// `height` are multiples of 16, at least 16 high, inside -2032..=2031.
    pub fn valid_shape(min_y: i32, height: i32) -> bool {
        min_y % 16 == 0
            && height % 16 == 0
            && height >= 16
            && min_y >= -2032
            && i64::from(min_y) + i64::from(height) <= 2032
    }
    pub fn vanilla(name: &str) -> Self {
        let (min_y, height, logical_height, has_skylight, has_ceiling, default_clock) = match name {
            "minecraft:the_nether" => (0, 256, 128, false, true, None),
            "minecraft:the_end" => (0, 256, 256, true, false, Some("minecraft:the_end")),
            // overworld_caves builds like the Overworld but has a ceiling.
            "minecraft:overworld_caves" => (-64, 384, 384, true, true, Some("minecraft:overworld")),
            _ => (-64, 384, 384, true, false, Some("minecraft:overworld")),
        };
        let ambient_light = match name {
            "minecraft:the_nether" => 0.1,
            "minecraft:the_end" => 0.25,
            _ => 0.0,
        };
        Self {
            name: name.to_owned(),
            min_y,
            height,
            logical_height,
            has_skylight,
            has_ceiling,
            ambient_light,
            default_clock: default_clock.map(str::to_owned),
        }
    }
    pub fn sections(&self) -> usize {
        (self.height / 16) as usize
    }
}

/// Mth.ceillog2(n): bits for a global palette over `n` values.
pub fn ceil_log2(n: usize) -> u8 {
    if n <= 1 {
        0
    } else {
        (usize::BITS - (n - 1).leading_zeros()) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::configuration::RegistryEntry;

    #[test]
    fn tags_replace_only_the_registries_a_packet_names() {
        let packet = |registry: &str, name: &str, ids: Vec<i32>| UpdateTags {
            registries: vec![crate::packets::configuration::RegistryTags {
                registry: registry.into(),
                tags: vec![crate::packets::configuration::TagEntry {
                    name: name.into(),
                    ids,
                }],
            }],
        };
        let mut dynamic = Dynamic::default();
        dynamic.add_tags(&packet("minecraft:dialog", "minecraft:a", vec![1, 2]));
        dynamic.add_tags(&packet("minecraft:item", "minecraft:b", vec![3]));
        dynamic.add_tags(&packet("minecraft:item", "minecraft:c", vec![4]));
        assert_eq!(
            dynamic.tag("minecraft:dialog", "minecraft:a"),
            Some(&[1, 2][..])
        );
        assert_eq!(dynamic.tag("minecraft:item", "minecraft:b"), None);
        assert_eq!(dynamic.tag("minecraft:item", "minecraft:c"), Some(&[4][..]));
    }

    #[test]
    fn tag_registries_are_bounded_and_known_ones_still_update() {
        let packet = |registry: String, id: i32| UpdateTags {
            registries: vec![crate::packets::configuration::RegistryTags {
                registry,
                tags: vec![crate::packets::configuration::TagEntry {
                    name: "minecraft:t".into(),
                    ids: vec![id],
                }],
            }],
        };
        let mut dynamic = Dynamic::default();
        dynamic.add_tags(&packet("minecraft:item".into(), 1));
        for i in 0..2 * MAX_TAG_REGISTRIES {
            dynamic.add_tags(&packet(format!("attack:registry_{i}"), 0));
        }
        assert_eq!(dynamic.tags.len(), MAX_TAG_REGISTRIES);
        // A registry kept before the bound is still replaced, and the others keep theirs.
        dynamic.add_tags(&packet("minecraft:item".into(), 7));
        assert_eq!(dynamic.tag("minecraft:item", "minecraft:t"), Some(&[7][..]));
        assert_eq!(dynamic.tags.len(), MAX_TAG_REGISTRIES);
        assert_eq!(
            dynamic.tag("attack:registry_0", "minecraft:t"),
            Some(&[0][..])
        );
        assert_eq!(dynamic.tag("attack:registry_600", "minecraft:t"), None);
    }

    #[test]
    fn synchronized_registries_are_bounded_by_count_entries_and_bytes() {
        let one = |registry: String| RegistryData {
            registry,
            entries: vec![RegistryEntry {
                id: "minecraft:a".into(),
                data: None,
            }],
        };
        let mut dynamic = Dynamic::default();
        for i in 0..MAX_REGISTRIES {
            dynamic.try_add(one(format!("attack:r{i}"))).unwrap();
        }
        assert!(dynamic.try_add(one("attack:extra".into())).is_err());
        assert_eq!(dynamic.registries.len(), MAX_REGISTRIES);
        // Replacing a kept registry still works at the cap.
        dynamic.try_add(one("attack:r0".into())).unwrap();

        let mut dynamic = Dynamic::default();
        let many: Vec<RegistryEntry> = (0..=MAX_REGISTRY_ENTRIES)
            .map(|i| RegistryEntry {
                id: format!("attack:e{i}"),
                data: None,
            })
            .collect();
        assert!(
            dynamic
                .try_add(RegistryData {
                    registry: "attack:many".into(),
                    entries: many,
                })
                .is_err()
        );
        assert!(dynamic.registries.is_empty());

        let mut dynamic = Dynamic::default();
        assert!(
            dynamic
                .try_add(RegistryData {
                    registry: "attack:big".into(),
                    entries: vec![RegistryEntry {
                        id: "attack:big".into(),
                        data: Some(Tag::ByteArray(vec![0; MAX_REGISTRY_BYTES + 1])),
                    }],
                })
                .is_err()
        );
        assert!(dynamic.registries.is_empty());
    }

    #[test]
    fn synced_names_look_up_builtin_then_synced_registries() {
        use crate::item::Names;
        let report = r#"{"minecraft:item":{"default":"minecraft:air","entries":{"minecraft:stone":{"protocol_id":1},"minecraft:air":{"protocol_id":0}},"protocol_id":5}}"#;
        let builtin = Builtin::parse(report).unwrap();
        let dynamic = Dynamic::default();
        let names = SyncedNames {
            builtin: &builtin,
            dynamic: &dynamic,
        };
        assert_eq!(
            names.name("minecraft:item", 1).as_deref(),
            Some("minecraft:stone")
        );
        assert_eq!(names.name("minecraft:item", 2), None);
        assert_eq!(names.name("minecraft:item", -1), None);
        assert_eq!(names.name("minecraft:unknown", 0), None);
    }

    #[test]
    fn synced_ids_are_the_reverse_of_synced_names() {
        let id = |text: &str| Identifier::parse_namespaced(text).unwrap();
        // Ids 0, 1, 2 and 4 are gaps: their empty names must not answer an id.
        let report = r#"{"minecraft:particle_type":{"entries":{"minecraft:flame":{"protocol_id":3},"mymod:spark":{"protocol_id":5}}}}"#;
        let builtin = Builtin::parse(report).unwrap();
        let mut dynamic = Dynamic::default();
        let names = SyncedNames {
            builtin: &builtin,
            dynamic: &dynamic,
        };
        let particles = id("minecraft:particle_type");
        let damage = id("minecraft:damage_type");
        assert_eq!(names.id(&particles, &id("minecraft:flame")), Some(3));
        assert_eq!(names.id(&particles, &id("mymod:spark")), Some(5));
        assert_eq!(names.id(&particles, &id("minecraft:unknown")), None);
        assert_eq!(
            names.id(&id("minecraft:unknown"), &id("minecraft:flame")),
            None
        );
        // Before the server synced it, a data registry answers nothing.
        assert_eq!(names.id(&damage, &id("minecraft:cactus")), None);
        // Synced out of alphabetical order: the ids are the order sent.
        dynamic.add(RegistryData {
            registry: "minecraft:damage_type".into(),
            entries: ["minecraft:in_fire", "minecraft:cactus", "minecraft:arrow"]
                .into_iter()
                .map(|name| RegistryEntry {
                    id: name.into(),
                    data: None,
                })
                .collect(),
        });
        let names = SyncedNames {
            builtin: &builtin,
            dynamic: &dynamic,
        };
        assert_eq!(names.id(&damage, &id("minecraft:in_fire")), Some(0));
        assert_eq!(names.id(&damage, &id("minecraft:cactus")), Some(1));
        assert_eq!(names.id(&damage, &id("minecraft:arrow")), Some(2));
        assert_eq!(names.id(&damage, &id("minecraft:unknown")), None);
    }

    #[test]
    fn parses_registry_reports() {
        let report = r#"{"minecraft:item":{"default":"minecraft:air","entries":{"minecraft:stone":{"protocol_id":1},"minecraft:air":{"protocol_id":0}},"protocol_id":5}}"#;
        let b = Builtin::parse(report).unwrap();
        let items = b.get("minecraft:item").unwrap();
        assert_eq!(items.name(1), Some("minecraft:stone"));
        assert_eq!(items.id("minecraft:air"), Some(0));
        assert_eq!(items.name(2), None);
    }

    /// #27794: vanilla's dimension types mean the same with every number in the smallest tag that
    /// holds it, as PicoLimbo sends them, and in the largest, flags included.
    #[test]
    fn dimension_types_are_the_same_in_any_numeric_tag() {
        fn whole(tag: &Tag) -> Option<i64> {
            match *tag {
                Tag::Byte(v) => Some(v.into()),
                Tag::Int(v) => Some(v.into()),
                _ => None,
            }
        }
        fn smallest(tag: &Tag) -> Option<Tag> {
            let v = whole(tag)?;
            Some(if let Ok(v) = i8::try_from(v) {
                Tag::Byte(v)
            } else if let Ok(v) = i16::try_from(v) {
                Tag::Short(v)
            } else {
                Tag::Int(v as i32)
            })
        }
        fn pack(tag: &Tag, number: &dyn Fn(&Tag) -> Option<Tag>) -> Tag {
            match tag {
                Tag::Compound(map) => Tag::Compound(
                    map.iter()
                        .map(|(k, v)| (k.clone(), pack(v, number)))
                        .collect(),
                ),
                other => number(other).unwrap_or_else(|| other.clone()),
            }
        }
        let double = |v: f64| Tag::Double(v.to_bits());
        let flag = |v: bool| Tag::Byte(v.into());
        type Row = (&'static str, i32, i32, i32, bool, bool, bool, f64, f64, i32);
        let rows: [Row; 4] = [
            ("overworld", -64, 384, 384, true, false, false, 1.0, 0.0, 0),
            (
                "overworld_caves",
                -64,
                384,
                384,
                true,
                true,
                false,
                1.0,
                0.0,
                0,
            ),
            ("the_nether", 0, 256, 128, false, true, true, 8.0, 0.1, 15),
            ("the_end", 0, 256, 256, true, false, true, 1.0, 0.25, 0),
        ];
        let sent = |number: &dyn Fn(&Tag) -> Option<Tag>| {
            let entries = rows
                .iter()
                .map(
                    |&(name, min_y, height, logical, sky, ceiling, fixed, scale, light, spawn)| {
                        let data = Tag::compound([
                            ("min_y", Tag::Int(min_y)),
                            ("height", Tag::Int(height)),
                            ("logical_height", Tag::Int(logical)),
                            ("has_skylight", flag(sky)),
                            ("has_ceiling", flag(ceiling)),
                            ("has_fixed_time", flag(fixed)),
                            ("has_ender_dragon_fight", flag(name == "the_end")),
                            ("coordinate_scale", double(scale)),
                            ("ambient_light", double(light)),
                            ("monster_spawn_block_light_limit", Tag::Int(spawn)),
                            (
                                "monster_spawn_light_level",
                                Tag::compound([
                                    ("min_inclusive", Tag::Int(0)),
                                    ("max_inclusive", Tag::Int(7)),
                                ]),
                            ),
                        ]);
                        RegistryEntry {
                            id: format!("test:{name}"),
                            data: Some(pack(&data, number)),
                        }
                    },
                )
                .collect();
            let mut dynamic = Dynamic::default();
            dynamic.add(RegistryData {
                registry: "minecraft:dimension_type".into(),
                entries,
            });
            dynamic.check_dimensions().unwrap();
            dynamic
        };
        let plain = sent(&|_| None);
        let packed = sent(&smallest);
        let wide = sent(&|tag| whole(tag).map(Tag::Long));
        for (id, row) in rows.iter().enumerate() {
            let id = id as i32;
            let dimension = plain.dimension(id);
            assert_eq!(
                (dimension.min_y, dimension.height, dimension.logical_height),
                (row.1, row.2, row.3)
            );
            assert_eq!(
                (dimension.has_skylight, dimension.has_ceiling),
                (row.4, row.5)
            );
            for other in [&packed, &wide] {
                assert_eq!(other.dimension(id), dimension);
                assert_eq!(other.dimension_json(id), plain.dimension_json(id));
            }
        }
    }

    /// `DimensionType.NETWORK_CODEC` refuses a type without its height, or with one that is no
    /// number or out of range, instead of guessing.
    #[test]
    fn an_unreadable_dimension_type_is_refused_by_name() {
        for height in [None, Some(Tag::String("256".into())), Some(Tag::Int(250))] {
            let mut fields = vec![
                ("min_y", Tag::Int(0)),
                ("logical_height", Tag::Int(128)),
                ("has_skylight", Tag::Byte(1)),
                ("has_ceiling", Tag::Byte(0)),
                ("ambient_light", Tag::Float(0)),
            ];
            fields.extend(height.map(|height| ("height", height)));
            let mut dynamic = Dynamic::default();
            dynamic.add(RegistryData {
                registry: "minecraft:dimension_type".into(),
                entries: vec![RegistryEntry {
                    id: "test:broken".into(),
                    data: Some(Tag::compound(fields)),
                }],
            });
            let why = dynamic.check_dimensions().unwrap_err();
            assert!(
                why.contains("test:broken") && why.contains("height"),
                "{why}"
            );
        }
    }

    /// A crafted huge protocol_id must error instead of allocating a
    /// name table of that size, and duplicate ids must error instead of
    /// silently overwriting.
    #[test]
    fn huge_or_duplicate_protocol_ids_are_rejected() {
        let huge =
            r#"{"minecraft:item":{"entries":{"minecraft:stone":{"protocol_id":2000000000}}}}"#;
        assert!(Builtin::parse(huge).is_err());
        let dup = r#"{"minecraft:item":{"entries":{"minecraft:stone":{"protocol_id":1},"minecraft:air":{"protocol_id":1}}}}"#;
        assert!(Builtin::parse(dup).is_err());
        // Sparse but sane ids (1 and 7, as LAN tests use) still parse.
        let sparse = r#"{"minecraft:block_entity_type":{"entries":{"minecraft:chest":{"protocol_id":1},"minecraft:sign":{"protocol_id":7}}}}"#;
        let b = Builtin::parse(sparse).unwrap();
        let x = b.get("minecraft:block_entity_type").unwrap();
        assert_eq!(x.name(7), Some("minecraft:sign"));
    }

    #[test]
    fn dynamic_registries_follow_arrival_order() {
        let mut d = Dynamic::default();
        d.add(RegistryData {
            registry: "minecraft:dimension_type".into(),
            entries: vec![
                RegistryEntry {
                    id: "minecraft:overworld".into(),
                    data: None,
                },
                RegistryEntry {
                    id: "minecraft:the_nether".into(),
                    data: Some(Tag::compound([
                        ("min_y", Tag::Int(0)),
                        ("height", Tag::Int(256)),
                        ("has_skylight", Tag::Byte(0)),
                    ])),
                },
            ],
        });
        assert_eq!(
            d.dimension(0),
            DimensionType::vanilla("minecraft:overworld")
        );
        assert_eq!(d.dimension(1).sections(), 16);
        assert!(!d.dimension(1).has_skylight);
        // The type's data leaves has_ceiling out; the Nether default holds.
        assert!(d.dimension(1).has_ceiling);
        assert_eq!(d.dimension(1).default_clock, None);
        // ...and so does its ambient light.
        assert_eq!(d.dimension(1).ambient_light, 0.1);
        assert_eq!(ceil_log2(35723), 16);
        assert_eq!(ceil_log2(65), 7);
        assert_eq!(ceil_log2(64), 6);
    }

    #[test]
    fn a_dimension_shape_the_codec_refuses_keeps_the_named_types() {
        let shape = |min_y: i32, height: i32| {
            let mut d = Dynamic::default();
            d.add(RegistryData {
                registry: "minecraft:dimension_type".into(),
                entries: vec![RegistryEntry {
                    id: "example:tall".into(),
                    data: Some(Tag::compound([
                        ("min_y", Tag::Int(min_y)),
                        ("height", Tag::Int(height)),
                    ])),
                }],
            });
            let t = d.dimension(0);
            (t.min_y, t.height)
        };
        // The tallest the codec takes, and a few it refuses.
        assert_eq!(shape(-2032, 4064), (-2032, 4064));
        assert_eq!(shape(0, 2_147_483_632), (-64, 384));
        assert_eq!(shape(0, 8), (-64, 384));
        assert_eq!(shape(-64, 100), (-64, 384));
        assert_eq!(shape(-2048, 256), (-64, 384));
        assert_eq!(shape(1024, 1024), (-64, 384));
    }

    #[test]
    fn dimension_reads_default_clock() {
        let mut d = Dynamic::default();
        d.add(RegistryData {
            registry: "minecraft:dimension_type".into(),
            entries: vec![RegistryEntry {
                id: "pack:custom".into(),
                data: Some(Tag::compound([
                    ("min_y", Tag::Int(-64)),
                    ("height", Tag::Int(384)),
                    ("logical_height", Tag::Int(384)),
                    ("has_skylight", Tag::Byte(1)),
                    ("default_clock", Tag::String("minecraft:overworld".into())),
                ])),
            }],
        });
        let dim = d.dimension(0);
        assert_eq!(dim.name, "pack:custom");
        assert_eq!(dim.default_clock.as_deref(), Some("minecraft:overworld"));
    }

    /// The server's dimension type reaches the game's facts through its JSON: a flag byte is a
    /// bool, a whole double an integer, and the attributes keep their keys.
    #[test]
    fn a_synchronized_type_becomes_the_games_facts() {
        use horizon_world::dimension_type::DimensionFacts;
        let mut d = Dynamic::default();
        d.add(RegistryData {
            registry: "minecraft:dimension_type".into(),
            entries: vec![RegistryEntry {
                id: "mymod:pocket".into(),
                data: Some(Tag::compound([
                    ("min_y", Tag::Int(0)),
                    ("height", Tag::Int(128)),
                    ("logical_height", Tag::Int(128)),
                    ("has_fixed_time", Tag::Byte(1)),
                    ("coordinate_scale", Tag::Double(2.0f64.to_bits())),
                    (
                        "attributes",
                        Tag::compound([
                            ("minecraft:gameplay/fast_lava", Tag::Byte(1)),
                            (
                                "minecraft:gameplay/sky_light_level",
                                Tag::Float(4.0f32.to_bits()),
                            ),
                        ]),
                    ),
                ])),
            }],
        });
        let (name, json) = d.dimension_json(0).unwrap();
        assert_eq!(name, "mymod:pocket");
        assert_eq!(json["has_fixed_time"], true);
        assert_eq!(json["coordinate_scale"], 2);
        let facts =
            DimensionFacts::patched(DimensionFacts::base_for_type(&name), &name, &json).unwrap();
        assert_eq!(facts.coordinate_scale, 2.0);
        assert!(facts.has_fixed_time && facts.fast_lava);
        assert_eq!(facts.sky_light_level, 4.0);
        assert_eq!(facts.height.height, 128);
        assert!(Dynamic::default().dimension_json(0).is_none());
    }

    #[test]
    fn dimension_reads_ambient_light() {
        let mut d = Dynamic::default();
        d.add(RegistryData {
            registry: "minecraft:dimension_type".into(),
            entries: vec![RegistryEntry {
                id: "pack:custom".into(),
                data: Some(Tag::compound([
                    ("height", Tag::Int(384)),
                    ("ambient_light", Tag::Float(0.375f32.to_bits())),
                ])),
            }],
        });
        assert_eq!(d.dimension(0).ambient_light, 0.375);
        // A world pack's JSON number, as Horizon's server sends it.
        d.add(RegistryData {
            registry: "minecraft:dimension_type".into(),
            entries: vec![RegistryEntry {
                id: "pack:custom".into(),
                data: Some(Tag::compound([(
                    "ambient_light",
                    Tag::Double(0.5f64.to_bits()),
                )])),
            }],
        });
        assert_eq!(d.dimension(0).ambient_light, 0.5);
    }
}
