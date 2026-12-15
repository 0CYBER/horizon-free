//! Typed reads of data maps (NeoForge's `DataMapType` and `IWithData.getData`): the value the
//! server's data packs and mods' files gave a registry entry, after every pack was applied.
use crate::{
    AttachmentCodec, AttachmentError, AttachmentType, Backend, BiomeKey, BlockEntityTypeKey,
    BlockKey, DataMapEntryKey, DataMapMerger, DataMapRemover, DataMapSync, DataMapType, EffectKey,
    EnchantmentKey, EntityTypeKey, FluidKey, Holder, Host, Identifier, ItemKey, NoBackend,
    ProfessionKey, ServerHost,
};
use horizon_core::nbt::{Limits, NamedTag, Tag};
use std::collections::{BTreeMap, BTreeSet};

/// A data map a mod registers and reads, typed (NeoForge's `DataMapType<R, T>`): its id, the
/// registry its entries are in (through [`DataMap::Entry`]), and how a value decodes.
///
/// Builtin maps are already registered. They return canonical codec NBT compounds,
/// including Float distances (with infinity preserved) and Int frequencies. Mod-defined
/// maps retain the JSON-to-NBT mapping below and may opt into client sync through
/// [`DataMap::sync`] / [`DataMapType::sync`].
///
/// Register a mod-defined map in `data_map_types` with [`DataMap::ty`], then read an entry's value with its
/// key's `data` ([`ItemKey::data`], [`EntityTypeKey::data`]...), or by name with
/// [`data_map_value`] and [`data_map_entries`] for a registry without a typed key. A value arrives as the NBT form of the JSON a file
/// held: a whole number is an `Int`, or a `Long` past `i32`, a fraction a `Double`, a boolean a
/// `Byte`, an object a `Compound` and an array a `List`. Integers outside signed
/// 64-bit range and `null` at any nesting depth return [`DataMapError::Undecodable`]
/// rather than changing the value. Fractional/exponent JSON tokens use the parser's
/// `f64` value; empty and heterogeneous arrays retain their elements.
///
/// ```
/// use mod_api::{DataMap, ItemKey, Tag};
/// /// `projecte:emc`: an item's EMC value.
/// struct Emc;
/// impl DataMap for Emc {
///     type Entry = ItemKey;
///     type Value = i64;
///     fn id(&self) -> &str {
///         "projecte:emc"
///     }
///     fn decode(&self, value: &Tag) -> Option<i64> {
///         match value {
///             Tag::Int(value) => Some(i64::from(*value)),
///             Tag::Long(value) => Some(*value),
///             _ => None,
///         }
///     }
/// }
/// assert_eq!(Emc.ty().registry, "minecraft:item");
/// ```
pub trait DataMap {
    /// The registry entries the map attaches values to: one of the [`DataMapEntry`] keys.
    type Entry: DataMapEntry;
    /// The value an entry holds.
    type Value;
    /// The map's id, `mod_id:name`, not in the `minecraft` namespace, as registered.
    fn id(&self) -> &str;
    /// Decode an entry's value, refusing one of another shape.
    fn decode(&self, value: &Tag) -> Option<Self::Value>;
    /// How layered files merge values for the same entry.
    fn merger(&self) -> DataMapMerger {
        DataMapMerger::Replace
    }
    /// How a file's `remove` list removes values for an entry.
    fn remover(&self) -> DataMapRemover {
        DataMapRemover::WholeEntry
    }
    /// How entry keys in the map's JSON files are resolved.
    fn entry_key(&self) -> DataMapEntryKey {
        DataMapEntryKey::RegistryId
    }
    /// Whether and how the server syncs this map to clients.
    fn sync(&self) -> DataMapSync {
        DataMapSync::ServerOnly
    }
    /// The type to push in `data_map_types`: this map's id, for its entries' registry,
    /// carrying its merger, remover, entry-key and sync choices.
    fn ty(&self) -> DataMapType {
        DataMapType::new(self.id(), <Self::Entry as entry::Entry>::REGISTRY)
            .merger(self.merger())
            .remover(self.remover())
            .entry_key(self.entry_key())
            .sync(self.sync())
    }
}

/// A registry entry a data map can attach a value to through a typed key. Sealed: a registry
/// without one is read by name with [`data_map_value`].
pub trait DataMapEntry: entry::Entry {}

mod entry {
    use super::*;

    /// The registry an entry is in, and its id there through the game's backend.
    pub trait Entry {
        /// The registry's id.
        const REGISTRY: &'static str;
        /// The entry's full registry id.
        fn id(&self, backend: &dyn Backend) -> Result<String, DataMapError>;
    }
}

/// `DataMapEntry` and `data` for a key whose id the keys backend answers.
macro_rules! typed_entries {
    ($($key:ty => $registry:literal, $id:ident;)+) => {$(
        impl DataMapEntry for $key {}
        impl entry::Entry for $key {
            const REGISTRY: &'static str = $registry;
            fn id(&self, backend: &dyn Backend) -> Result<String, DataMapError> {
                key_id_result(backend.$id(*self))
            }
        }
        impl $key {
            /// This entry's value in data map `map` (`Holder.getData`), as the server's data
            /// packs and mods' files left it: the newest file wins, a `#tag` entry gives every
            /// entry in the tag its value, `replace` and `remove` apply, and conditional files
            /// and values count only when their conditions hold. `Ok(None)` where the map
            /// gives this entry no value.
            ///
            /// Server side: the server merges the maps when its data loads, on a world's first
            /// open and after every `/reload`, and a read sees the last load whole, never a mix
            /// of two. Readable from `data_maps_updated` on, in the world and while data
            /// reloads. A reload that drops a value drops it here too.
            pub fn data<M: DataMap<Entry = $key>>(
                self,
                host: &dyn Host,
                map: &M,
            ) -> Result<Option<M::Value>, DataMapError> {
                data(&self, host, map)
            }
        }
    )+};
}
trait KeyIdResult {
    fn into_result(self) -> Result<String, DataMapError>;
}
impl KeyIdResult for String {
    fn into_result(self) -> Result<String, DataMapError> {
        Ok(self)
    }
}
impl KeyIdResult for Result<String, crate::GameEventKeyError> {
    fn into_result(self) -> Result<String, DataMapError> {
        self.map_err(|error| match error {
            crate::GameEventKeyError::Unavailable => DataMapError::Unavailable,
            crate::GameEventKeyError::InvalidKey => DataMapError::InvalidKey,
        })
    }
}
fn key_id_result(value: impl KeyIdResult) -> Result<String, DataMapError> {
    value.into_result()
}
typed_entries! {
    crate::GameEventKey => "minecraft:game_event", game_event_key_id;
    ItemKey => "minecraft:item", item_key_id;
    BlockKey => "minecraft:block", block_key_id;
    FluidKey => "minecraft:fluid", fluid_key_id;
    EffectKey => "minecraft:mob_effect", effect_key_id;
    EntityTypeKey => "minecraft:entity_type", entity_type_key_id;
    EnchantmentKey => "minecraft:enchantment", enchantment_key_id;
    BlockEntityTypeKey => "minecraft:block_entity_type", block_entity_type_key_id;
}
impl DataMapEntry for BiomeKey {}
impl entry::Entry for BiomeKey {
    const REGISTRY: &'static str = "minecraft:worldgen/biome";
    fn id(&self, backend: &dyn Backend) -> Result<String, DataMapError> {
        backend.biome_key_id(*self).map_err(|error| match error {
            crate::BiomeKeyError::Unavailable => DataMapError::Unavailable,
            crate::BiomeKeyError::WrongGeneration => DataMapError::InvalidKey,
        })
    }
}
impl BiomeKey {
    /// Read this biome's data as for [`ItemKey::data`]. Expired or foreign tokens
    /// return [`DataMapError::InvalidKey`]; no installed registry returns `Unavailable`.
    pub fn data<M: DataMap<Entry = BiomeKey>>(
        self,
        host: &dyn Host,
        map: &M,
    ) -> Result<Option<M::Value>, DataMapError> {
        data(&self, host, map)
    }
}
impl DataMapEntry for ProfessionKey {}
impl entry::Entry for ProfessionKey {
    const REGISTRY: &'static str = "minecraft:villager_profession";
    fn id(&self, _: &dyn Backend) -> Result<String, DataMapError> {
        Ok(self.0.to_string())
    }
}
impl ProfessionKey {
    /// This profession's value in data map `map`, as for [`ItemKey::data`].
    pub fn data<M: DataMap<Entry = ProfessionKey>>(
        &self,
        host: &dyn Host,
        map: &M,
    ) -> Result<Option<M::Value>, DataMapError> {
        data(self, host, map)
    }
}

/// Why a data map read has no answer. An entry the map gives no value is `Ok(None)`, not one of
/// these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum DataMapError {
    /// No data maps are loaded here: a client with no synced data maps, a server
    /// before its world's data first loads, or a host with no game behind it.
    Unavailable,
    /// No mod registered the map for the entry's registry in the current data load
    /// (`data_map_types`).
    UnknownType,
    /// The entry's value is not one the map's [`DataMap::decode`] takes.
    Undecodable,
    /// The key is expired, belongs to another world, or was never issued by this generation.
    InvalidKey,
}
impl NoBackend for DataMapError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

/// `entry`'s value in `map`, decoded.
fn data<M: DataMap>(
    entry: &M::Entry,
    host: &dyn Host,
    map: &M,
) -> Result<Option<M::Value>, DataMapError> {
    let backend = crate::backend_of(host).ok_or_else(DataMapError::no_backend)?;
    let id = entry::Entry::id(entry, backend)?;
    let registry = <M::Entry as entry::Entry>::REGISTRY;
    match backend.data_map_value(registry, &id, map.id())? {
        Some(value) => map
            .decode(&value)
            .map(Some)
            .ok_or(DataMapError::Undecodable),
        None => Ok(None),
    }
}

/// Entry `entry` (its full id, `minecraft:pig`) of registry `registry`: its raw value in data
/// map `map` (`IRegistryExtension.getData`), for a registry without a typed key, read as a
/// key's `data` reads it. The value is the map's NBT, not yet decoded.
pub fn data_map_value(
    host: &dyn Host,
    registry: &str,
    entry: &str,
    map: &str,
) -> Result<Option<Tag>, DataMapError> {
    let backend = crate::backend_of(host).ok_or_else(DataMapError::no_backend)?;
    backend.data_map_value(registry, entry, map)
}

/// Every entry of `registry` that data map `map` gives a value, with that value, in id order
/// (`IRegistryExtension.getDataMap`): the whole merged map of the last data load.
pub fn data_map_entries(
    host: &dyn Host,
    registry: &str,
    map: &str,
) -> Result<Vec<(String, Tag)>, DataMapError> {
    let backend = crate::backend_of(host).ok_or_else(DataMapError::no_backend)?;
    backend.data_map_entries(registry, map)
}

/// Read-only registry and tag view for inspecting or merging raw data-map values.
///
/// Supports both the map's own entry registry ([`DataMapContext::registry`]) and
/// cross-registry lookups (for example, an item-keyed map whose values reference
/// another registry's entries or `#tag` holder sets).
pub trait DataMapContext {
    /// The canonical identifier of the map's own entry registry.
    fn registry(&self) -> &Identifier;

    /// Whether `entry` is a known entry of `registry` in the active registry tables.
    fn contains_entry(&self, registry: &Identifier, entry: &Identifier) -> bool;

    /// The members of `tag` in `registry` in holder order.
    ///
    /// Returns `Some(members)` for any bound tag (including `Some(vec![])` for a bound
    /// empty tag), and `None` for an unbound tag or unknown registry.
    fn tag_members(&self, registry: &Identifier, tag: &Identifier) -> Option<Vec<Identifier>>;

    /// Expand a holder-set value (`#tag`, an admitted direct entry ID, or a list) in `registry`,
    /// preserving order and deduplicating first occurrences.
    ///
    /// Returns `None` when `value` references an unbound tag, an unknown direct ID, or has an
    /// invalid shape.
    fn holder_set(&self, registry: &Identifier, value: &Tag) -> Option<Vec<Identifier>> {
        expand_holder_set(self, registry, value)
    }
}

fn push_unique(seen: &mut BTreeSet<Identifier>, out: &mut Vec<Identifier>, id: Identifier) {
    if seen.insert(id.clone()) {
        out.push(id);
    }
}

fn expand_holder_ref<C: DataMapContext + ?Sized>(
    ctx: &C,
    registry: &Identifier,
    text: &str,
    seen: &mut BTreeSet<Identifier>,
    out: &mut Vec<Identifier>,
) -> Option<()> {
    if let Some(tag) = text.strip_prefix('#') {
        let tag_id = Identifier::parse(tag).ok()?;
        let members = ctx.tag_members(registry, &tag_id)?;
        for member in members {
            push_unique(seen, out, member);
        }
        return Some(());
    }
    let entry_id = Identifier::parse(text).ok()?;
    if !ctx.contains_entry(registry, &entry_id) {
        return None;
    }
    push_unique(seen, out, entry_id);
    Some(())
}

fn expand_holder_set<C: DataMapContext + ?Sized>(
    ctx: &C,
    registry: &Identifier,
    value: &Tag,
) -> Option<Vec<Identifier>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    match value {
        Tag::String(text) => {
            let text = text.to_string().ok()?;
            expand_holder_ref(ctx, registry, &text, &mut seen, &mut out)?;
            Some(out)
        }
        Tag::List(items) => {
            for item in items {
                let Tag::String(text) = item else {
                    return None;
                };
                let text = text.to_string().ok()?;
                expand_holder_ref(ctx, registry, &text, &mut seen, &mut out)?;
            }
            Some(out)
        }
        _ => None,
    }
}

/// A read-only [`DataMapContext`] backed by a live [`Host`], built with [`data_map_context`].
// no wire: borrows the active host backend for read-only registry and tag queries.
// exhaustive: fields are private; constructed only through `data_map_context`.
pub struct HostDataMapContext<'a> {
    backend: &'a dyn Backend,
    registry: Identifier,
}

impl DataMapContext for HostDataMapContext<'_> {
    fn registry(&self) -> &Identifier {
        &self.registry
    }

    fn contains_entry(&self, registry: &Identifier, entry: &Identifier) -> bool {
        self.backend
            .data_map_contains_entry(&registry.to_string(), &entry.to_string())
            .unwrap_or(false)
    }

    fn tag_members(&self, registry: &Identifier, tag: &Identifier) -> Option<Vec<Identifier>> {
        self.backend
            .data_map_tag_members(&registry.to_string(), &tag.to_string())
            .ok()
            .flatten()
    }
}

/// Build a read-only [`DataMapContext`] for data map `map` of `registry` against `host`.
///
/// Returns [`DataMapError::Unavailable`] when data maps are not loaded on `host`, and
/// [`DataMapError::UnknownType`] when `map` is not registered for `registry`.
pub fn data_map_context<'a>(
    host: &'a dyn Host,
    registry: &str,
    map: &str,
) -> Result<HostDataMapContext<'a>, DataMapError> {
    let backend = crate::backend_of(host).ok_or_else(DataMapError::no_backend)?;
    let registry = backend.data_map_registry(registry, map)?;
    Ok(HostDataMapContext { backend, registry })
}

/// Why one entry yielded by [`data_map_decoded_entries`] could not be decoded.
// no wire: yielded in-process by the decoded-entries iterator; entries cross as Tag values, never this error.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DataMapEntryDecodeError {
    /// The full id (or literal key) of the offending entry.
    pub entry: String,
}

/// Typed iterator over every entry of a [`DataMap`], in id order.
///
/// Each item yields `Ok((entry_id, decoded_value))`, or `Err(DataMapEntryDecodeError { entry })`
/// when [`DataMap::decode`] returns `None`. An undecodable entry is reported as its own error
/// item without stopping the walk, so remaining entries still arrive.
// no wire: a borrowed in-process iterator over entries already fetched through the host; it is never serialized.
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct DataMapDecodedEntries<'a, M: DataMap> {
    map: &'a M,
    entries: std::vec::IntoIter<(String, Tag)>,
}

impl<M: DataMap> Iterator for DataMapDecodedEntries<'_, M> {
    type Item = Result<(String, M::Value), DataMapEntryDecodeError>;

    fn next(&mut self) -> Option<Self::Item> {
        let (entry, raw) = self.entries.next()?;
        Some(match self.map.decode(&raw) {
            Some(value) => Ok((entry, value)),
            None => Err(DataMapEntryDecodeError { entry }),
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.entries.size_hint()
    }
}

impl<M: DataMap> ExactSizeIterator for DataMapDecodedEntries<'_, M> {}
impl<M: DataMap> std::iter::FusedIterator for DataMapDecodedEntries<'_, M> {}

/// Read every entry of `map`, decoded, in id order.
///
/// Returns `Err(DataMapError)` when data maps are unavailable or `map` was not registered for
/// its registry. Otherwise returns a typed iterator that yields each entry in id order and
/// reports any undecodable entry as its own `Err(DataMapEntryDecodeError)` item without
/// stopping the walk.
pub fn data_map_decoded_entries<'a, M: DataMap>(
    host: &dyn Host,
    map: &'a M,
) -> Result<DataMapDecodedEntries<'a, M>, DataMapError> {
    let entries = data_map_entries(host, <M::Entry as entry::Entry>::REGISTRY, map.id())?;
    Ok(DataMapDecodedEntries {
        map,
        entries: entries.into_iter(),
    })
}

/// Why a data map could not be projected into a client-safe value.
// no wire: a server-side read and attachment write failure, never sent to a client.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DataMapProjectionError {
    /// The map could not be read on this server.
    Read(DataMapError),
    /// One entry's value did not decode into the map's typed value.
    Malformed {
        /// The full id of the offending entry.
        entry: String,
    },
    /// The attachment was not declared with `sync: true`.
    NotSync,
    /// The projection's encoded form is too large to send safely.
    TooLarge {
        /// The encoded size in bytes.
        bytes: usize,
        /// The largest size this projection allows.
        limit: usize,
    },
    /// Writing or queuing the attachment sync failed.
    Attachment(AttachmentError),
}

impl From<DataMapError> for DataMapProjectionError {
    fn from(error: DataMapError) -> Self {
        Self::Read(error)
    }
}

impl From<AttachmentError> for DataMapProjectionError {
    fn from(error: AttachmentError) -> Self {
        Self::Attachment(error)
    }
}

/// Decode every entry of `map` into an ordered, client-safe projection. A
/// malformed value fails the whole projection rather than being skipped.
/// This walks the whole map on each call (O(entries)): call it after a data
/// load, not every tick.
pub fn project_data_map<M: DataMap>(
    host: &dyn Host,
    map: &M,
) -> Result<BTreeMap<String, M::Value>, DataMapProjectionError> {
    let mut projected = BTreeMap::new();
    for item in data_map_decoded_entries(host, map)? {
        let (entry, decoded) = item.map_err(|error| DataMapProjectionError::Malformed {
            entry: error.entry,
        })?;
        projected.insert(entry, decoded);
    }
    Ok(projected)
}

/// The bytes an attachment value takes when the engine encodes its sync
/// message. A value too large for the connection is never written, so other
/// pending changes for the holder still reach clients.
fn encoded_projection_len<T>(
    codec: &AttachmentCodec<T>,
    value: &T,
) -> Result<usize, AttachmentError> {
    let compound = (codec.encode)(value)?;
    let named = NamedTag {
        name: "".into(),
        tag: Tag::Compound(compound),
    };
    horizon_core::nbt::write_named(&named, Limits::network())
        .map(|bytes| bytes.len())
        .map_err(|_| AttachmentError::Encode)
}

/// A server-side declaration that projects one data map into a synced attachment.
///
/// Data maps stay server-only. A mod relying on a small client-side view reads
/// the map after its data loads, stores the decoded entries in this attachment
/// and lets the normal attachment sync send only that view to the clients that
/// see `holder`; no whole data pack crosses the wire.
// no wire: a mod-local map and a host-local attachment key, neither sent as a value.
// exhaustive: its fields are private, so mods can only construct it with `new`.
pub struct DataMapProjection<M: DataMap>
where
    M::Value: 'static,
{
    map: M,
    attachment: AttachmentType<BTreeMap<String, M::Value>>,
    max_bytes: usize,
}

impl<M: DataMap> DataMapProjection<M>
where
    M::Value: Clone + Send + Sync + 'static,
{
    /// The largest encoded projection sent by default. An attachment sync that
    /// cannot be written leaves every other pending change for that holder
    /// unsent, so keep this well below a payload frame.
    pub const DEFAULT_MAX_BYTES: usize = 256 * 1024;

    /// A projection of `map` into `attachment`, which must have `sync: true` and a codec.
    pub fn new(map: M, attachment: AttachmentType<BTreeMap<String, M::Value>>) -> Self {
        Self::with_limit(map, attachment, Self::DEFAULT_MAX_BYTES)
    }

    /// The same projection with an explicit encoded-size limit.
    pub fn with_limit(
        map: M,
        attachment: AttachmentType<BTreeMap<String, M::Value>>,
        max_bytes: usize,
    ) -> Self {
        Self {
            map,
            attachment,
            max_bytes,
        }
    }

    /// Read the map now, replace the projection at `holder` and queue its sync.
    /// `set` already queues the sync of a `sync: true` attachment, so this does
    /// not send a second notification. Call this from a server hook after the
    /// data load, not from a client.
    ///
    /// The encoded size is checked before the write: an oversized projection is
    /// refused without touching the holder's attachment, so unrelated pending
    /// sync changes are still sent.
    pub fn sync(
        &self,
        host: &mut dyn ServerHost,
        holder: Holder,
    ) -> Result<(), DataMapProjectionError> {
        if !self.attachment.sync {
            return Err(DataMapProjectionError::NotSync);
        }
        let projected = project_data_map(&*host, &self.map)?;
        let codec = self
            .attachment
            .codec
            .as_ref()
            .ok_or(AttachmentError::InvalidSyncPolicy)?;
        let bytes = encoded_projection_len(codec, &projected)?;
        if bytes > self.max_bytes {
            return Err(DataMapProjectionError::TooLarge {
                bytes,
                limit: self.max_bytes,
            });
        }
        self.attachment.set(host, holder, projected)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host whose data maps hold `test:emc` for items, coal at 10 and a stick at a string,
    /// and `test:hardness` for blocks, stone at 3; every other read answers no value.
    struct Maps;
    impl crate::host::data_maps::DataMapsBackend for Maps {
        fn data_map_value(
            &self,
            registry: &str,
            entry: &str,
            map: &str,
        ) -> Result<Option<Tag>, DataMapError> {
            match (registry, map, entry) {
                ("minecraft:item", "test:emc", "test:coal") => Ok(Some(Tag::Int(10))),
                ("minecraft:item", "test:emc", "test:stick") => Ok(Some(Tag::String("ten".into()))),
                ("minecraft:item", "test:emc", _) => Ok(None),
                ("minecraft:block", "test:hardness", "test:stone") => Ok(Some(Tag::Long(3))),
                ("minecraft:block", "test:hardness", _) => Ok(None),
                _ => Err(DataMapError::UnknownType),
            }
        }
        fn data_map_entries(
            &self,
            registry: &str,
            map: &str,
        ) -> Result<Vec<(String, Tag)>, DataMapError> {
            match (registry, map) {
                ("minecraft:block", "test:hardness") => {
                    Ok(vec![("test:stone".into(), Tag::Long(3))])
                }
                ("minecraft:item", "test:emc") => Ok(vec![
                    ("test:coal".into(), Tag::Int(10)),
                    ("test:stick".into(), Tag::String("ten".into())),
                    ("test:zinc".into(), Tag::Long(25)),
                ]),
                _ => Err(DataMapError::UnknownType),
            }
        }
        fn data_map_registry(&self, registry: &str, map: &str) -> Result<Identifier, DataMapError> {
            let canonical = Identifier::parse(registry).map_err(|_| DataMapError::UnknownType)?;
            match (canonical.to_string().as_str(), map) {
                ("minecraft:item", "test:emc") | ("minecraft:block", "test:hardness") => {
                    Ok(canonical)
                }
                _ => Err(DataMapError::UnknownType),
            }
        }
        fn data_map_contains_entry(
            &self,
            registry: &str,
            entry: &str,
        ) -> Result<bool, DataMapError> {
            Ok(matches!(
                (registry, entry),
                (
                    "minecraft:item",
                    "test:coal" | "test:stick" | "minecraft:oak_log"
                ) | ("minecraft:block", "test:stone" | "test:dirt")
                    | ("mekanism:module", "mekanism:laser" | "mekanism:vision")
            ))
        }
        fn data_map_tag_members(
            &self,
            registry: &str,
            tag: &str,
        ) -> Result<Option<Vec<Identifier>>, DataMapError> {
            let ids = |list: &[&str]| list.iter().map(|s| Identifier::parse(s).unwrap()).collect();
            Ok(match (registry, tag) {
                ("minecraft:item", "test:fuels") => Some(ids(&["test:stick", "test:coal"])),
                ("minecraft:item", "test:empty") => Some(Vec::new()),
                ("mekanism:module", "mekanism:all_modules") => {
                    Some(ids(&["mekanism:vision", "mekanism:laser"]))
                }
                _ => None,
            })
        }
    }
    impl crate::host::keys::KeysBackend for Maps {
        fn item_key_id(&self, key: ItemKey) -> String {
            ["test:coal", "test:stick", "test:air"][key.0 as usize].into()
        }
        fn block_key_id(&self, key: BlockKey) -> String {
            ["test:stone", "test:dirt"][key.0 as usize].into()
        }
    }
    impl Host for Maps {
        fn backend(&self) -> Option<crate::BackendRef<'_>> {
            Some(crate::BackendRef::of(self))
        }
    }
    crate::impl_host_areas!(Maps);
    crate::impl_backend_areas!(Maps, except(data_maps, keys));
    impl Backend for Maps {}

    /// No game behind it.
    struct Bare;
    impl Host for Bare {}
    crate::impl_host_areas!(Bare);

    fn number(value: &Tag) -> Option<i64> {
        match value {
            Tag::Int(value) => Some(i64::from(*value)),
            Tag::Long(value) => Some(*value),
            _ => None,
        }
    }
    struct Emc;
    impl DataMap for Emc {
        type Entry = ItemKey;
        type Value = i64;
        fn id(&self) -> &str {
            "test:emc"
        }
        fn decode(&self, value: &Tag) -> Option<i64> {
            number(value)
        }
    }
    struct Hardness;
    impl DataMap for Hardness {
        type Entry = BlockKey;
        type Value = i64;
        fn id(&self) -> &str {
            "test:hardness"
        }
        fn decode(&self, value: &Tag) -> Option<i64> {
            number(value)
        }
    }
    /// A map no mod registered.
    struct Unregistered;
    impl DataMap for Unregistered {
        type Entry = ItemKey;
        type Value = i64;
        fn id(&self) -> &str {
            "test:unregistered"
        }
        fn decode(&self, value: &Tag) -> Option<i64> {
            number(value)
        }
    }

    #[test]
    fn a_read_decodes_the_value_and_tells_no_value_from_a_refusal() {
        assert_eq!(ItemKey(0).data(&Maps, &Emc), Ok(Some(10)));
        assert_eq!(BlockKey(0).data(&Maps, &Hardness), Ok(Some(3)));
        assert_eq!(ItemKey(2).data(&Maps, &Emc), Ok(None));
        assert_eq!(BlockKey(1).data(&Maps, &Hardness), Ok(None));
        assert_eq!(ItemKey(1).data(&Maps, &Emc), Err(DataMapError::Undecodable));
        assert_eq!(
            ItemKey(0).data(&Maps, &Unregistered),
            Err(DataMapError::UnknownType)
        );
        assert_eq!(ItemKey(0).data(&Bare, &Emc), Err(DataMapError::Unavailable));
        assert_eq!(
            BlockKey(0).data(&Bare, &Hardness),
            Err(DataMapError::Unavailable)
        );
    }

    #[test]
    fn a_projection_decodes_every_entry_and_refuses_a_malformed_one() {
        assert_eq!(
            project_data_map(&Maps, &Hardness),
            Ok(BTreeMap::from([("test:stone".into(), 3)]))
        );
        assert_eq!(
            project_data_map(&Maps, &Emc),
            Err(DataMapProjectionError::Malformed {
                entry: "test:stick".into()
            })
        );
        assert_eq!(
            project_data_map(&Maps, &Unregistered),
            Err(DataMapProjectionError::Read(DataMapError::UnknownType))
        );
        assert_eq!(
            project_data_map(&Bare, &Hardness),
            Err(DataMapProjectionError::Read(DataMapError::Unavailable))
        );
    }

    /// A server host with no backend: enough for the policy check, which runs
    /// before the projection reads or writes anything.
    struct NoBackendServer;
    impl Host for NoBackendServer {}
    crate::impl_host_areas!(NoBackendServer);
    impl ServerHost for NoBackendServer {}
    crate::impl_server_host_areas!(NoBackendServer);

    #[test]
    fn a_projection_refuses_a_non_sync_attachment_before_touching_the_host() {
        let non_sync = AttachmentType::<BTreeMap<String, i64>> {
            namespace: "test",
            name: "local",
            default: BTreeMap::new,
            codec: None,
            copy_on_death: false,
            sync: false,
        };
        let mut host = NoBackendServer;
        assert_eq!(
            DataMapProjection::new(Hardness, non_sync).sync(&mut host, Holder::Level),
            Err(DataMapProjectionError::NotSync)
        );
    }

    #[test]
    fn a_projection_size_is_measured_before_the_attachment_is_written() {
        let codec = AttachmentCodec::<BTreeMap<String, i64>> {
            encode: |value| {
                let mut compound = crate::Compound::new();
                for (name, amount) in value {
                    compound.insert(name.as_str().into(), Tag::Int(*amount as i32));
                }
                Ok(compound)
            },
            decode: |_| Ok(BTreeMap::new()),
        };
        let value = BTreeMap::from([("test:stone".to_owned(), 3_i64)]);
        let bytes = encoded_projection_len(&codec, &value).expect("value encodes");
        assert!(bytes > 0);
        assert!(bytes <= DataMapProjection::<Hardness>::DEFAULT_MAX_BYTES);
    }

    #[test]
    fn a_maps_type_names_its_entries_registry() {
        assert_eq!(Emc.ty(), DataMapType::new("test:emc", "minecraft:item"));
        assert_eq!(Hardness.ty().registry, "minecraft:block");
    }

    #[test]
    fn decoded_entries_yields_in_order_and_reports_malformed_items_without_stopping() {
        let items: Vec<_> = data_map_decoded_entries(&Maps, &Emc)
            .expect("registered map")
            .collect();
        assert_eq!(
            items,
            vec![
                Ok(("test:coal".into(), 10)),
                Err(DataMapEntryDecodeError {
                    entry: "test:stick".into(),
                }),
                Ok(("test:zinc".into(), 25)),
            ]
        );
        assert!(matches!(
            data_map_decoded_entries(&Bare, &Emc),
            Err(DataMapError::Unavailable)
        ));
    }

    #[test]
    fn a_read_by_name_reaches_the_whole_map() {
        assert_eq!(
            data_map_value(&Maps, "minecraft:block", "test:stone", "test:hardness"),
            Ok(Some(Tag::Long(3)))
        );
        assert_eq!(
            data_map_entries(&Maps, "minecraft:block", "test:hardness"),
            Ok(vec![("test:stone".into(), Tag::Long(3))])
        );
        assert_eq!(
            data_map_entries(&Bare, "minecraft:block", "test:hardness"),
            Err(DataMapError::Unavailable)
        );
    }

    #[test]
    fn context_supplies_registry_identity_entry_checks_and_holder_sets() {
        let id = |s: &str| Identifier::parse(s).unwrap();
        assert_eq!(
            data_map_context(&Bare, "minecraft:item", "test:emc").err(),
            Some(DataMapError::Unavailable)
        );
        assert_eq!(
            data_map_context(&Maps, "minecraft:item", "test:unregistered").err(),
            Some(DataMapError::UnknownType)
        );

        let ctx = data_map_context(&Maps, "item", "test:emc").expect("registered map");
        assert_eq!(ctx.registry(), &id("minecraft:item"));

        // Same-registry and cross-registry entry checks.
        let items = ctx.registry().clone();
        let modules = id("mekanism:module");
        assert!(ctx.contains_entry(&items, &id("test:coal")));
        assert!(!ctx.contains_entry(&items, &id("test:missing")));
        assert!(ctx.contains_entry(&modules, &id("mekanism:laser")));
        assert!(!ctx.contains_entry(&modules, &id("mekanism:missing")));

        // Tag members preserve holder order and distinguish bound empty tags from unbound tags.
        assert_eq!(
            ctx.tag_members(&items, &id("test:fuels")),
            Some(vec![id("test:stick"), id("test:coal")])
        );
        assert_eq!(ctx.tag_members(&items, &id("test:empty")), Some(vec![]));
        assert_eq!(ctx.tag_members(&items, &id("test:unbound")), None);
        assert_eq!(
            ctx.tag_members(&modules, &id("mekanism:all_modules")),
            Some(vec![id("mekanism:vision"), id("mekanism:laser")])
        );

        // Holder-set expansion: #tag, direct ID (including default minecraft namespace), lists with dedup.
        assert_eq!(
            ctx.holder_set(&items, &Tag::String("#test:fuels".into())),
            Some(vec![id("test:stick"), id("test:coal")])
        );
        assert_eq!(
            ctx.holder_set(&items, &Tag::String("#test:empty".into())),
            Some(vec![])
        );
        assert_eq!(
            ctx.holder_set(&items, &Tag::String("oak_log".into())),
            Some(vec![id("minecraft:oak_log")])
        );
        assert_eq!(
            ctx.holder_set(
                &items,
                &Tag::List(vec![
                    Tag::String("#test:fuels".into()),
                    Tag::String("test:coal".into()),
                    Tag::String("minecraft:oak_log".into()),
                ])
            ),
            Some(vec![
                id("test:stick"),
                id("test:coal"),
                id("minecraft:oak_log"),
            ])
        );
        assert_eq!(
            ctx.holder_set(&modules, &Tag::String("#mekanism:all_modules".into())),
            Some(vec![id("mekanism:vision"), id("mekanism:laser")])
        );
        assert_eq!(ctx.holder_set(&items, &Tag::List(vec![])), Some(vec![]));

        // Unbound tags, unknown direct IDs, and invalid shapes return None.
        assert_eq!(
            ctx.holder_set(&items, &Tag::String("#test:unbound".into())),
            None
        );
        assert_eq!(
            ctx.holder_set(&items, &Tag::String("test:missing".into())),
            None
        );
        assert_eq!(
            ctx.holder_set(
                &items,
                &Tag::List(vec![
                    Tag::String("test:coal".into()),
                    Tag::String("test:missing".into()),
                ])
            ),
            None
        );
        assert_eq!(ctx.holder_set(&items, &Tag::Int(42)), None);
        assert_eq!(ctx.holder_set(&items, &Tag::List(vec![Tag::Int(1)])), None);
    }
}
