//! Typed, server-side registries whose values come from code mods.
use super::*;
use crate::wire::{Reader, Wire, WireError, Writer, resource_layout};
use std::sync::atomic::AtomicBool;

/// A code registry's full name and the type every contributor and reader agrees on.
/// A mod on the other target can define its own copy of this key and value type.
/// The game checks the Wire layout before delivering any values.
// no wire: the key stays in the mod, only its name and layout cross.
#[non_exhaustive]
pub struct ModRegistry<T> {
    name: &'static str,
    marker: PhantomData<fn() -> T>,
}

impl<T> ModRegistry<T> {
    /// Name a registry, for example `"chemistry:gas"`. Its owner must declare it
    /// in [`Hooks::register`](crate::Hooks::register).
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            marker: PhantomData,
        }
    }
}

/// A typed key assigned to one registration. Only its name belongs in a save.
// no wire: registration slots are local to the current load.
#[non_exhaustive]
pub struct ModRegistryEntry<T> {
    registry: &'static str,
    name: String,
    slot: u32,
    marker: PhantomData<fn() -> T>,
}

impl<T> ModRegistryEntry<T> {
    /// The entry's canonical identifier, suitable for a later lookup by name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

struct RegistryTable<T> {
    entries: Vec<(Arc<str>, T)>,
    slots: HashMap<Arc<str>, usize>,
}

struct RegistryReceiver<T> {
    decoded: OnceLock<RegistryTable<T>>,
    published: AtomicBool,
}

/// One mod's own copy of a server-side registry. Keep it with the mod's hooks or
/// Parts. During registration it has no values. When registration seals, each
/// reader decodes the final table once, on its own target. Reads then stay local.
// no wire: the receiver owns decoded values local to the reader's target.
#[non_exhaustive]
pub struct ModRegistryReader<T> {
    registry: &'static str,
    receiver: Arc<RegistryReceiver<T>>,
}

impl<T> Clone for ModRegistryReader<T> {
    fn clone(&self) -> Self {
        Self {
            registry: self.registry,
            receiver: self.receiver.clone(),
        }
    }
}

impl<T> ModRegistryReader<T> {
    fn table(&self) -> Option<&RegistryTable<T>> {
        if self.receiver.published.load(Ordering::Acquire) {
            self.receiver.decoded.get()
        } else {
            None
        }
    }

    /// The value at the registered slot. A key from another registry or a
    /// reused slot occupied by a different name never selects a value.
    pub fn get(&self, _host: &dyn ServerHost, key: &ModRegistryEntry<T>) -> Option<&T> {
        if self.registry != key.registry {
            return None;
        }
        let (name, value) = self.table()?.entries.get(key.slot as usize)?;
        (name.as_ref() == key.name).then_some(value)
    }

    /// Resolve a full entry name. A missing entry stays absent.
    pub fn by_name(&self, _host: &dyn ServerHost, name: &str) -> Option<&T> {
        let table = self.table()?;
        Some(&table.entries[*table.slots.get(name)?].1)
    }

    /// Every entry once, in mod dispatch order and then the order of registrations
    /// by that mod. Never use an ordinal from this iterator as a persistent id.
    pub fn iter(&self, _host: &dyn ServerHost) -> impl ExactSizeIterator<Item = (&str, &T)> {
        self.table()
            .map_or(&[][..], |table| table.entries.as_slice())
            .iter()
            .map(|(name, value)| (name.as_ref(), value))
    }
}

/// The receiver the game calls when every mod has registered.
// hidden: type-erased registration transport for ModRegistryReader.
#[doc(hidden)]
pub trait ModRegistrySink: Send + Sync {
    /// Stage a complete table, reporting how many entries decoded successfully.
    fn stage_entries(&self, entries: &[(String, Vec<u8>)]) -> Option<u32>;
    /// Let the reader use its table only after every reader has decoded it.
    fn publish_entries(&self) -> bool;
}

crate::wire::wire_handlers::handler!(dyn ModRegistrySink, "ModRegistrySink");

impl<T: Wire + Send + Sync> ModRegistrySink for RegistryReceiver<T> {
    fn stage_entries(&self, entries: &[(String, Vec<u8>)]) -> Option<u32> {
        let mut table = RegistryTable {
            entries: Vec::with_capacity(entries.len()),
            slots: HashMap::with_capacity(entries.len()),
        };
        for (index, (name, bytes)) in entries.iter().enumerate() {
            let Ok(value) = Reader::decode(bytes) else {
                return u32::try_from(index).ok();
            };
            let name: Arc<str> = name.as_str().into();
            table.slots.insert(name.clone(), index);
            table.entries.push((name, value));
        }
        self.decoded.set(table).ok()?;
        u32::try_from(entries.len()).ok()
    }

    fn publish_entries(&self) -> bool {
        self.decoded.get().is_some() && !self.published.swap(true, Ordering::Release)
    }
}

/// Registration transport for mod-owned code registries.
// hidden: typed declaration, reader creation and registration go through dyn Registrar.
#[doc(hidden)]
pub trait ModRegistriesRegistrar {
    /// Register a receiver of the final table.
    fn bind_mod_registry(
        &mut self,
        registry: &str,
        layout: Option<u64>,
        declare: bool,
        sink: Arc<dyn ModRegistrySink>,
    );

    /// Contribute a single value and receive the slot reserved for its name.
    fn add_mod_registry_entry(
        &mut self,
        registry: &str,
        layout: Option<u64>,
        name: &str,
        bytes: Option<Vec<u8>>,
    ) -> Option<u32>;
}

fn data_layout<T: Wire>() -> Option<u64> {
    let (layout, resource) = resource_layout::<T>();
    (!resource).then_some(layout)
}

impl dyn Registrar + '_ {
    /// Declare a server-side code registry in this mod's own namespace and
    /// receive a reader. Exactly one mod declares each registry. The registry name
    /// cannot shadow a built-in or a datapack registry. Values must be plain Wire
    /// data without any handler resources.
    pub fn declare_registry<T: Wire + Send + Sync + 'static>(
        &mut self,
        key: &ModRegistry<T>,
    ) -> ModRegistryReader<T> {
        self.bind_registry(key, true)
    }

    /// Ask to read the completed registry in this mod. The same key and value
    /// layout work across native and wasm mods. Missing declarations or different
    /// layouts refuse installation, even if the reader is never used.
    pub fn read_registry<T: Wire + Send + Sync + 'static>(
        &mut self,
        key: &ModRegistry<T>,
    ) -> ModRegistryReader<T> {
        self.bind_registry(key, false)
    }

    fn bind_registry<T: Wire + Send + Sync + 'static>(
        &mut self,
        key: &ModRegistry<T>,
        declare: bool,
    ) -> ModRegistryReader<T> {
        let receiver = Arc::new(RegistryReceiver {
            decoded: OnceLock::new(),
            published: AtomicBool::new(false),
        });
        self.bind_mod_registry(key.name, data_layout::<T>(), declare, receiver.clone());
        ModRegistryReader {
            registry: key.name,
            receiver,
        }
    }

    /// Contribute a value to a server-side code registry. Use a full name in this
    /// mod's own namespace. A key reserves a slot during registration. The whole
    /// installation is refused on duplicate names, incompatible layouts, missing
    /// registries, data over 1 MiB per value or an undecodable value.
    pub fn register<T: Wire>(
        &mut self,
        key: &ModRegistry<T>,
        name: &str,
        value: T,
    ) -> Option<ModRegistryEntry<T>> {
        let layout = data_layout::<T>();
        let bytes = layout.and_then(|_| {
            let mut writer = Writer::new();
            writer.limit(crate::MAX_DATAPACK_ENTRY_BYTES);
            writer.put(&value);
            writer.error().is_none().then(|| writer.into_bytes())
        });
        let slot = self.add_mod_registry_entry(key.name, layout, name, bytes)?;
        Some(ModRegistryEntry {
            registry: key.name,
            name: name.to_owned(),
            slot,
            marker: PhantomData,
        })
    }
}

/// A code registry's names in sealed order. Values belong to the receivers.
pub fn mod_registry_entries(registry: &str) -> Option<Vec<crate::Identifier>> {
    let table = installed()?;
    let names = table.mod_registries.get(registry)?;
    names
        .entries
        .iter()
        .map(|entry| crate::Identifier::parse_namespaced(&entry.id))
        .collect()
}

/// Membership in a sealed code registry, or None for a different kind of registry.
pub fn mod_registry_contains(registry: &str, id: &str) -> Option<bool> {
    Some(
        installed()?
            .mod_registries
            .get(registry)?
            .slots
            .contains_key(id),
    )
}
