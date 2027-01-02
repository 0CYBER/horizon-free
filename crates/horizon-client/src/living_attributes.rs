//! The live attribute map of a living entity, shared by the player, mobs,
//! armor stands and the dragon: vanilla's `AttributeMap` over the type's
//! defaults, the `attributes` NBT list (`AttributeMap.pack` and `apply`) and
//! the item and enchantment modifiers of `LivingEntity.collectEquipmentChanges`.
//!
//! A player owns its map from the start. The others build theirs on first use
//! (an item with attribute modifiers, a read through a `LivingRef`, the save),
//! because most mobs never need one and a map costs a few KiB.
use crate::Result;
use horizon_client_core::nbt_value::{float, string, text};
use horizon_items::{
    enchant::Enchantments,
    equipment::Equipment,
    items::{ItemStack, Items},
};
use std::{
    convert::Infallible,
    fmt, io,
    sync::{Arc, OnceLock},
};
use {
    horizon_core::nbt::Tag,
    horizon_world::{
        attribute_map::ValueKind,
        attributes::{
            AttributeError, Definition, Instance, Modifier, Operation, Packed,
            entity::Catalog,
            live::{Dirty, Identities, LiveAttributes},
        },
    },
};

/// An entity's attribute instances, as a player has them.
pub type Live = LiveAttributes<Box<dyn Identities>>;

pub(crate) fn attribute_error(error: impl fmt::Debug) -> io::Error {
    io::Error::other(format!("movement attribute: {error:?}"))
}

/// A map over `entity`'s type defaults, with no instance yet
/// (`new AttributeMap(DefaultAttributes.getSupplier(type))`). Holder hashes are
/// the registry order, instance identities count up from 1.
pub fn new_live(catalog: &Arc<Catalog>, entity: &str) -> Result<Live> {
    let hashes: Vec<i32> = (0..catalog.attributes().count() as i32).collect();
    let mut identity = 0i32;
    let next: Box<dyn Identities> = Box::new(move || {
        identity = identity.wrapping_add(1);
        identity
    });
    Ok(LiveAttributes::new(catalog.clone(), entity, &hashes, next).map_err(attribute_error)?)
}

/// `EquipmentSlotGroup.test`: whether an item modifier of slot `group` applies
/// in the worn or held `slot`.
pub fn modifier_applies(group: &str, slot: &str) -> bool {
    group == slot
        || group == "any"
        || (group == "hand" && matches!(slot, "mainhand" | "offhand"))
        || (group == "armor" && matches!(slot, "feet" | "legs" | "chest" | "head"))
}

/// [`modifier_applies`] with a named group's coverage: vanilla group names
/// follow vanilla rules, while a named group applies in every slot when its
/// coverage is `None` and only in the covered slots when it is `Some`.
pub fn modifier_applies_covered(
    group: &str,
    coverage: Option<&std::collections::BTreeSet<horizon_core::equipment_slot::EquipmentSlot>>,
    slot: &str,
) -> bool {
    if matches!(
        group,
        "any"
            | "hand"
            | "armor"
            | "mainhand"
            | "offhand"
            | "head"
            | "chest"
            | "legs"
            | "feet"
            | "body"
            | "saddle"
    ) {
        return modifier_applies(group, slot);
    }
    match coverage {
        None => true,
        Some(slots) => horizon_items::equipment::SLOT_NAMES
            .iter()
            .position(|name| *name == slot)
            .is_some_and(|index| {
                slots.contains(&horizon_core::equipment_slot::EquipmentSlot::ALL[index])
            }),
    }
}

fn operation_named(name: &str) -> Operation {
    match name {
        "add_multiplied_base" => Operation::AddMultipliedBase,
        "add_multiplied_total" => Operation::AddMultipliedTotal,
        _ => Operation::AddValue,
    }
}

/// Adds (or, with `present` false, removes) a transient modifier: the
/// `removeModifier(id)` then `addTransientModifier` of
/// `LivingEntity.collectEquipmentChanges`. An attribute the entity type does not
/// have is left alone.
pub fn set_modifier(
    attributes: &mut Live,
    attribute: &str,
    id: &str,
    amount: f64,
    operation: &str,
    present: bool,
) -> Result<()> {
    let Some(key) = attributes.key(attribute) else {
        return Ok(());
    };
    let Some(handle) = attributes
        .get_instance(Some(key))
        .map_err(attribute_error)?
    else {
        return Ok(());
    };
    let modifier = Modifier::new(id, amount, operation_named(operation))?;
    attributes
        .edit(&handle, |value, observer| {
            value.remove(modifier.id(), observer)?;
            if present {
                value.add_transient(modifier, observer)?;
            }
            Ok(())
        })
        .map_err(attribute_error)?;
    Ok(())
}

/// `AttributeMap.pack` in `AttributeInstance.Packed.LIST_CODEC`'s form: each
/// instance's id, base and, with `modifiers`, its permanent modifiers.
pub fn pack(attributes: &Live, modifiers: bool) -> Vec<Tag> {
    attributes
        .instances()
        .map(|(_, key, instance)| packed_entry(key.name(), instance, modifiers).tag)
        .collect()
}

/// One instance's entry of `pack`.
fn packed_entry(name: &str, instance: &Instance, modifiers: bool) -> Entry {
    let packed = instance.pack();
    let mut entry = vec![
        ("id", string(name)),
        ("base", Tag::Double(packed.base.to_bits())),
    ];
    // `modifiers` is an optional field whose default is the empty list.
    if modifiers && !packed.modifiers.is_empty() {
        let modifiers = packed
            .modifiers
            .iter()
            .map(|m| {
                let operation = match m.operation() {
                    Operation::AddValue => "add_value",
                    Operation::AddMultipliedBase => "add_multiplied_base",
                    Operation::AddMultipliedTotal => "add_multiplied_total",
                };
                Tag::compound([
                    ("id", string(m.id())),
                    ("amount", Tag::Double(m.amount().to_bits())),
                    ("operation", string(operation)),
                ])
            })
            .collect();
        entry.push(("modifiers", Tag::List(modifiers)));
    }
    Entry {
        tag: Tag::compound(entry),
        source: BaseSource::Live,
    }
}

/// The permanent modifiers decoded by `AttributeModifier.CODEC`.
pub(crate) fn saved_modifiers(entry: &Tag) -> Vec<Modifier> {
    match entry.get("modifiers") {
        Some(Tag::List(l)) => l
            .iter()
            .filter_map(|m| {
                let operation = match text(m.get("operation"))?.as_str() {
                    "add_value" => Operation::AddValue,
                    "add_multiplied_base" => Operation::AddMultipliedBase,
                    "add_multiplied_total" => Operation::AddMultipliedTotal,
                    _ => return None,
                };
                Modifier::new(&text(m.get("id"))?, float(m.get("amount"))?, operation).ok()
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `AttributeMap.apply` of a saved `attributes` list: each known attribute
/// takes its saved base and permanent modifiers; unknown ones are skipped.
pub fn apply_saved(attributes: &mut Live, saved: Option<&Tag>) -> Result<()> {
    let Some(Tag::List(list)) = saved else {
        return Ok(());
    };
    apply_entries(attributes, list, BaseSource::Saved)
}

#[derive(Clone, Copy)]
pub(crate) enum BaseSource {
    Saved,
    Live,
}

/// A map rebuild may read both entries loaded from a world and entries
/// changed by a command since then. Only the former need the missing-mod
/// check for widened bounds.
#[derive(Clone)]
struct Entry {
    tag: Tag,
    source: BaseSource,
}
impl Entry {
    fn get(&self, key: &str) -> Option<&Tag> {
        self.tag.get(key)
    }

    fn named(&self, name: &str) -> bool {
        text(self.get("id")).as_deref() == Some(name)
    }
}

fn apply_entries(attributes: &mut Live, list: &[Tag], source: BaseSource) -> Result<()> {
    apply_list(attributes, list.iter().map(|tag| (tag, source)))
}

fn apply_list<'a>(
    attributes: &mut Live,
    entries: impl Iterator<Item = (&'a Tag, BaseSource)>,
) -> Result<()> {
    for (entry, source) in entries {
        let Some(key) = text(entry.get("id"))
            .and_then(|id| attributes.key(&horizon_core::identifier::full(&id)))
        else {
            continue;
        };
        let modifiers = saved_modifiers(entry);
        let base = float(entry.get("base")).unwrap_or(0.0);
        let base = match source {
            BaseSource::Saved => {
                let definition = attributes.catalog().attribute(key.attribute()).definition;
                loaded_base(key.name(), definition, base)
            }
            // AttributeInstance.setBaseValue keeps the live base, even outside the
            // effective bounds. A lazy map rebuild is not another world load.
            BaseSource::Live => base,
        };
        let packed = Packed { base, modifiers };
        let Some(handle) = attributes
            .get_instance(Some(key))
            .map_err(attribute_error)?
        else {
            continue;
        };
        attributes
            .edit(&handle, |value, observer| value.apply(&packed, observer))
            .map_err(attribute_error)?;
    }
    Ok(())
}

/// A saved base as a load takes it (arismoko/horizon#3728): one outside the attribute's
/// bounds, saved while a mod had widened them, is clamped into them, and the
/// first such base of each attribute in a world load is logged
/// ([`LOAD_CLAMPS`]). Any other base, NaN included, stays as saved, as
/// vanilla's `AttributeInstance.load` keeps it.
pub fn loaded_base(name: &str, definition: Definition, base: f64) -> f64 {
    loaded_base_in(&LOAD_CLAMPS, name, definition, base).0
}

/// [`loaded_base`] against the clamps `log` holds for its load, with whether
/// this clamp was the one logged.
fn loaded_base_in(log: &ClampLog, name: &str, definition: Definition, base: f64) -> (f64, bool) {
    let Some((min, max)) = definition.bounds() else {
        return (base, false);
    };
    if (min..=max).contains(&base) || base.is_nan() {
        return (base, false);
    }
    let logged = log.first(name);
    if logged {
        log::warn!(
            "Horizon: a saved {name} base of {base} is outside its bounds [{min}, {max}] (a mod that widened them is not loaded): clamped"
        );
    }
    (base.clamp(min, max), logged)
}

/// The clamps of the world being loaded: [`loaded_base`] warns once per
/// attribute in each world load, and each world open starts a new load.
pub static LOAD_CLAMPS: ClampLog = ClampLog::new();

/// The attributes whose saved base one load has clamped and logged (arismoko/horizon#3728).
pub struct ClampLog(std::sync::Mutex<std::collections::BTreeSet<String>>);
impl ClampLog {
    pub const fn new() -> Self {
        Self(std::sync::Mutex::new(std::collections::BTreeSet::new()))
    }
    /// A new load: each attribute's first clamp is logged again.
    pub fn begin_load(&self) {
        self.names().clear();
    }
    /// Whether this is the first clamp of `name` in the load.
    fn first(&self, name: &str) -> bool {
        self.names().insert(name.to_owned())
    }
    fn names(&self) -> std::sync::MutexGuard<'_, std::collections::BTreeSet<String>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
impl Default for ClampLog {
    fn default() -> Self {
        Self::new()
    }
}

/// Modifiers that cannot be recovered from a save when a live map is
/// rebuilt. Most entities never need either list.
#[derive(Clone, Default)]
struct RuntimeModifiers {
    transient: Vec<(Arc<str>, Modifier)>,
    previous: Vec<(Arc<str>, Modifier)>,
}

/// The attribute map of a mob, an armor stand or the dragon.
///
/// Nothing is allocated for an entity that wears nothing with modifiers and is
/// not asked: `map` and `worn` stay empty, and `saved` holds only the loaded
/// `attributes` entries nothing else models. Once built, by a read too, the
/// map stays until `invalidate` drops it.
#[derive(Clone, Default)]
pub struct LivingAttributes {
    map: OnceLock<Box<Live>>,
    /// The items whose modifiers the map holds, by `EquipmentSlot` ordinal
    /// (`LivingEntity.lastEquipmentItems`).
    worn: Option<Box<[Option<ItemStack>; 8]>>,
    /// The loaded `attributes` entries, applied when the map is built.
    saved: Option<Box<[Entry]>>,
    runtime: Option<Box<RuntimeModifiers>>,
}
impl fmt::Debug for LivingAttributes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LivingAttributes")
            .field("live", &self.map.get().is_some())
            .field("saved", &self.saved.as_ref().map_or(0, |s| s.len()))
            .field("transient", &self.transient().len())
            .finish()
    }
}
impl LivingAttributes {
    fn transient(&self) -> &[(Arc<str>, Modifier)] {
        self.runtime.as_ref().map_or(&[], |r| &r.transient)
    }

    /// Keeps the entries of a loaded `attributes` list that `keep` accepts
    /// (`LivingEntity.readAdditionalSaveData`), for the map to take.
    pub fn load(&mut self, saved: Option<&Tag>, keep: impl Fn(&str) -> bool) {
        self.load_from(saved, BaseSource::Saved, keep);
    }

    pub(crate) fn load_from(
        &mut self,
        saved: Option<&Tag>,
        source: BaseSource,
        keep: impl Fn(&str) -> bool,
    ) {
        let Some(Tag::List(list)) = saved else {
            return;
        };
        let kept: Vec<_> = list
            .iter()
            .filter(|e| text(e.get("id")).is_some_and(|id| keep(&id)))
            .cloned()
            .map(|tag| Entry { tag, source })
            .collect();
        self.saved = (!kept.is_empty()).then(|| kept.into_boxed_slice());
        self.invalidate();
    }

    /// `AttributeMap.apply` when `EntityDataAccessor.setData` loads the existing
    /// living entity. Omitted entries survive. `AttributeInstance.apply` can
    /// also keep a modifier in its old operation after its id changes operation,
    /// so packing and rebuilding would lose part of the next computed value.
    pub fn reloaded(
        &self,
        incoming: &Self,
        catalog: &Arc<Catalog>,
        entity: &str,
        seed: impl FnOnce() -> Vec<Tag>,
    ) -> Result<Option<Self>> {
        // A worn item's modifiers stay on the live map, and `setHealth` clamps with them.
        if self.saved.is_none() && self.runtime.is_none() && !self.has_worn() {
            return Ok(None);
        }
        let mut map = if let Some(live) = self.built() {
            let mut map = live.clone();
            apply_entries(&mut map, &seed(), BaseSource::Live)?;
            map
        } else {
            self.build(catalog, entity, seed())?
        };
        incoming.apply_kept(&mut map)?;
        // Keep only entries this store owns. Copying the seed into saved
        // would undo later changes in finalize when the map is rebuilt.
        let saved: Vec<_> = map
            .instances()
            .filter(|(_, key, _)| {
                self.saved_entry(key.name()).is_some() || incoming.saved_entry(key.name()).is_some()
            })
            .map(|(_, key, value)| packed_entry(key.name(), value, true))
            .collect();
        // A loaded permanent modifier can replace a mod's transient one.
        // Don't bring the displaced modifier back on the next rebuild.
        let mut runtime = self.runtime.clone();
        if let Some(r) = &mut runtime {
            r.previous.clear();
            r.transient.retain(|(name, modifier)| {
                map.lookup(map.key(name).as_ref())
                    .and_then(|h| map.instance(&h).ok())
                    .and_then(|v| v.modifier(modifier.id()))
                    .is_some_and(|m| m.same_identity(modifier))
            });
        }
        Ok(Some(Self {
            map: OnceLock::from(Box::new(map)),
            saved: (!saved.is_empty()).then(|| saved.into_boxed_slice()),
            runtime: runtime.filter(|r| !r.transient.is_empty()),
            worn: self.worn.clone(),
        }))
    }

    /// Forgets the loaded attributes the entity type has no instance of, as
    /// `AttributeMap.apply` skips them and `pack` never writes them.
    pub fn retain_supplier(&mut self, catalog: &Catalog, entity: &str) {
        let Some(saved) = self.saved.as_deref() else {
            return;
        };
        let kept: Vec<_> = saved
            .iter()
            .filter(|e| {
                text(e.get("id"))
                    .and_then(|id| catalog.id(&id))
                    .is_some_and(|id| catalog.default_base(entity, id).is_some())
            })
            .cloned()
            .collect();
        self.saved = (!kept.is_empty()).then(|| kept.into_boxed_slice());
    }

    /// Whether the map holds an item's modifiers, which a slot emptied since
    /// has to take away.
    pub fn has_worn(&self) -> bool {
        self.worn
            .as_ref()
            .is_some_and(|w| w.iter().any(Option::is_some))
    }

    /// Whether a map built now would hold something of `name` beyond the
    /// type's default: a loaded or written base or permanent modifier, or a
    /// mod's transient modifier. A built map answers for itself, and item
    /// modifiers only live on a built one.
    pub fn holds(&self, name: &str) -> bool {
        self.saved_entry(name).is_some() || self.transient().iter().any(|(n, _)| &**n == name)
    }

    /// Drops the map, because what it was built from changed: the next use
    /// builds it again and the next equipment pass puts the item modifiers back.
    pub fn invalidate(&mut self) {
        if let Some(map) = self.map.take() {
            // A write to a different, modeled attribute can change the seed.
            // Keep the operation-only entries of the attributes we own.
            let mut previous = Vec::new();
            if self.saved.is_some() {
                for (_, key, value) in map.instances() {
                    for m in value.previous_operations() {
                        if self.saved_entry(key.name()).is_some() {
                            previous.push((Arc::from(key.name()), m.clone()));
                        }
                    }
                }
            }
            if !previous.is_empty() || self.runtime.is_some() {
                let r = self.runtime.get_or_insert_with(Box::default);
                r.previous = previous;
                if r.transient.is_empty() && r.previous.is_empty() {
                    self.runtime = None;
                }
            }
        }
        self.worn = None;
    }

    /// One saved instance per id, including when a load applied several
    /// entries for that attribute. The next lazy rebuild takes the merged one.
    pub(crate) fn remember_instance(&mut self, name: &str, value: &Instance) {
        self.remember(name, packed_entry(name, value, true));
    }

    fn remember(&mut self, name: &str, entry: Entry) {
        let mut saved = self.saved.take().map(Vec::from).unwrap_or_default();
        let mut replacement = Some(entry);
        saved.retain_mut(|entry| {
            if text(entry.get("id")).as_deref() != Some(name) {
                return true;
            }
            let Some(first) = replacement.take() else {
                return false;
            };
            *entry = first;
            true
        });
        saved.extend(replacement);
        self.saved = Some(saved.into_boxed_slice());
    }

    /// The loaded `attributes` entry kept for `name`, if one was kept: its
    /// saved base and permanent modifiers, for a map of one's own (a sulfur
    /// cube's archetype map) to take the same values the live map would.
    pub fn saved_entry(&self, name: &str) -> Option<&Tag> {
        self.saved
            .iter()
            .flat_map(|s| s.iter())
            .find(|entry| entry.named(name))
            .map(|entry| &entry.tag)
    }

    /// Whether a map not built yet would hold something of `name` past the
    /// type's default: a loaded entry or a mod's transient modifier names it.
    /// A read that finds neither can take the default without building.
    pub fn unbuilt_names(&self, name: &str) -> bool {
        self.holds(name)
    }

    /// The ids of `attribute`'s modifiers the map holds from the items it last
    /// collected (`lastEquipmentItems`), the ones `collectEquipmentChanges`
    /// takes away first. A read that puts the current gear's modifiers in
    /// drops these, so it never mixes two equipment states.
    pub fn worn_modifier_ids(&self, attribute: &str, items: &Items) -> Vec<String> {
        let Some(worn) = self.worn.as_deref() else {
            return Vec::new();
        };
        let mut ids = Vec::new();
        for (slot, stack) in worn.iter().enumerate() {
            let Some(stack) = stack else {
                continue;
            };
            let slot_name = horizon_items::equipment::SLOT_NAMES[slot];
            for row in crate::item_attributes::attribute_modifiers(stack, items).iter() {
                if row.attribute == attribute
                    && modifier_applies_covered(&row.slot, row.coverage.as_ref(), slot_name)
                {
                    ids.push(row.id.clone());
                }
            }
        }
        ids
    }

    /// The map, if it is built.
    pub fn built(&self) -> Option<&Live> {
        self.map.get().map(|map| &**map)
    }

    /// Whether an instance of `name` exists without building the map: a
    /// loaded saved entry for it, or one in the built map.
    pub fn has_instance(&self, name: &str) -> bool {
        if self.saved_entry(name).is_some() {
            return true;
        }
        self.built()
            .is_some_and(|map| map.instances().any(|(_, key, _)| key.name() == name))
    }

    fn apply_kept(&self, live: &mut Live) -> Result<()> {
        if let Some(saved) = &self.saved {
            apply_list(live, saved.iter().map(|e| (&e.tag, e.source)))?;
        }
        Ok(())
    }

    fn build(&self, catalog: &Arc<Catalog>, entity: &str, seed: Vec<Tag>) -> Result<Live> {
        let mut live = new_live(catalog, entity)?;
        apply_entries(&mut live, &seed, BaseSource::Live)?;
        self.apply_kept(&mut live)?;
        let Some(runtime) = &self.runtime else {
            return Ok(live);
        };
        for (name, modifier) in &runtime.transient {
            let Some(key) = live.key(name) else {
                continue;
            };
            let Some(handle) = live.get_instance(Some(key)).map_err(attribute_error)? else {
                continue;
            };
            live.edit(&handle, |value, observer| {
                value.add_or_update_transient(modifier.clone(), observer)
            })
            .map_err(attribute_error)?;
        }
        for (name, modifier) in &runtime.previous {
            if let Some(handle) = live.lookup(live.key(name).as_ref()) {
                live.edit(&handle, |value, observer| {
                    value.restore_previous_operation(modifier.clone(), observer)
                })
                .map_err(attribute_error)?;
            }
        }
        Ok(live)
    }

    /// Edits `name`'s instance (`AttributeMap.getInstance`, then the edit),
    /// building the map first: a mod's write. None for an attribute the
    /// entity type does not have. With `persist`, the instance's base and
    /// permanent modifiers then replace its saved entry, so a rebuilt map and
    /// the save keep them; without, another record (`finalize`'s) holds them.
    pub fn edit<R>(
        &mut self,
        catalog: &Arc<Catalog>,
        entity: &str,
        name: &str,
        persist: bool,
        seed: impl FnOnce() -> Vec<Tag>,
        edit: impl FnOnce(
            &mut Instance,
            &mut Dirty<'_>,
        ) -> std::result::Result<R, AttributeError<Infallible>>,
    ) -> Option<R> {
        if self.map.get().is_none() {
            let built = self.build(catalog, entity, seed()).ok()?;
            self.map.get_or_init(|| Box::new(built));
        }
        let map = self.map.get_mut()?;
        let key = map.key(name)?;
        let handle = map.get_instance(Some(key)).ok()??;
        let out = map.edit(&handle, edit).ok()?;
        if persist {
            let entry = packed_entry(name, map.instance(&handle).ok()?, true);
            self.remember(name, entry);
        }
        Some(out)
    }

    /// `AttributeMap.getInstance(name)` with no edit: builds the map first if
    /// needed and creates the instance at the type's base value when none
    /// exists, so it is what `pack` saves from then on. When newly created,
    /// its packed entry also replaces its saved entry, so a rebuilt map keeps
    /// it after the map is dropped. An existing instance is left untouched:
    /// its base and modifiers stay as they are. False for an attribute the
    /// entity type does not have in its supplier (`createInstance` returning
    /// null): nothing is created and no map is built for it.
    pub fn ensure_instance(
        &mut self,
        catalog: &Arc<Catalog>,
        entity: &str,
        name: &str,
        seed: impl FnOnce() -> Vec<Tag>,
    ) -> bool {
        // An instance already there is the common case on a repeated call:
        // `getInstance` returns it without touching anything.
        if self.built().is_some_and(|map| {
            map.key(name)
                .is_some_and(|key| map.lookup(Some(&key)).is_some())
        }) {
            return true;
        }
        // The supplier decides whether an instance can exist at all, and
        // checking it first keeps a type without `name` from building a map.
        let Some(id) = catalog.id(name) else {
            return false;
        };
        if catalog.default_base(entity, id).is_none() {
            return false;
        }
        if self.map.get().is_none() {
            let built = match self.build(catalog, entity, seed()) {
                Ok(built) => built,
                Err(_) => return false,
            };
            self.map.get_or_init(|| Box::new(built));
        }
        let Some(map) = self.map.get_mut() else {
            return false;
        };
        let Some(key) = map.key(name) else {
            return false;
        };
        if map.lookup(Some(&key)).is_some() {
            // The build just made it, from the saved entries or a transient
            // modifier: it already has its saved entry or never gets one.
            return true;
        }
        let Some(handle) = map.get_instance(Some(key)).ok().flatten() else {
            return false;
        };
        let entry = match map.instance(&handle) {
            Ok(instance) => packed_entry(name, instance, true),
            Err(_) => return true,
        };
        // Persist the new instance's entry now, because `invalidate` may drop
        // the map before the save and a rebuilt map must still have it.
        if self.saved_entry(name).is_none() {
            let mut saved = self.saved.take().map(Vec::from).unwrap_or_default();
            saved.push(entry);
            self.saved = Some(saved.into_boxed_slice());
        }
        true
    }

    /// Puts a permanent modifier of another record (`finalize`'s) on a built map in place, or
    /// with `None` takes the one with id `id` away: the item modifiers the map holds stay. A map
    /// not built yet takes the modifier from its seed.
    pub fn set_permanent(&mut self, name: &str, id: &str, modifier: Option<Modifier>) {
        let Some(map) = self.map.get_mut() else {
            return;
        };
        let Some(key) = map.key(name) else {
            return;
        };
        let written = map.get_instance(Some(key)).and_then(|handle| {
            let Some(handle) = handle else {
                return Ok(());
            };
            map.edit(&handle, |value, observer| {
                value.remove(id, observer)?;
                if let Some(modifier) = modifier {
                    value.add_permanent(modifier, observer)?;
                }
                Ok(())
            })
        });
        // A map that refused the write is out of date: the next use builds it again.
        if written.is_err() {
            self.invalidate();
        }
    }

    /// Keeps a mod's transient modifier on `name` for the next build, or
    /// with `None` forgets the one with id `id`.
    pub fn keep_transient(&mut self, name: &str, id: &str, modifier: Option<Modifier>) {
        if modifier.is_none() && self.runtime.is_none() {
            return;
        }
        let runtime = self.runtime.get_or_insert_with(Box::default);
        let list = &mut runtime.transient;
        list.retain(|(n, m)| !(&**n == name && m.id() == id));
        if let Some(modifier) = modifier {
            list.push((Arc::from(name), modifier));
        }
        if list.is_empty() && runtime.previous.is_empty() {
            self.runtime = None;
        }
    }

    /// Whether a mod's transient modifier with id `id` is on `name`.
    pub fn has_transient(&self, name: &str, id: &str) -> bool {
        self.transient()
            .iter()
            .any(|(n, m)| &**n == name && m.id() == id)
    }

    /// `AttributeMap.getValue` or `getBaseValue` of `name`: None for an
    /// attribute the entity type does not have. `seed` is what the entity keeps
    /// of its attributes elsewhere, in the `attributes` list's form; it is only
    /// asked for when the map is not built yet. The map built for the read is
    /// kept, so the next read allocates nothing.
    pub fn read(
        &self,
        catalog: &Arc<Catalog>,
        entity: &str,
        name: &str,
        kind: ValueKind,
        seed: impl FnOnce() -> Vec<Tag>,
    ) -> Option<f64> {
        let map = self.built_or_build(catalog, entity, seed)?;
        map.value_of(name, kind).ok()
    }

    /// `AttributeInstance.getModifiers` of `name`, in the order they were
    /// added: None for an attribute the entity type does not have, an empty
    /// list for one no modifier is on (an instance is created only by a write,
    /// a worn item or the saved list). Read as `read` reads the value, over
    /// the same built map.
    pub fn modifiers(
        &self,
        catalog: &Arc<Catalog>,
        entity: &str,
        name: &str,
        seed: impl FnOnce() -> Vec<Tag>,
    ) -> Option<Vec<Modifier>> {
        let map = self.built_or_build(catalog, entity, seed)?;
        let key = map.key(name)?;
        map.value(Some(key.clone()), ValueKind::Base).ok()?;
        Some(
            map.lookup(Some(&key))
                .and_then(|handle| map.instance(&handle).ok())
                .map(|instance| instance.modifiers().to_vec())
                .unwrap_or_default(),
        )
    }

    /// The map, built from `seed` if this is its first use.
    fn built_or_build(
        &self,
        catalog: &Arc<Catalog>,
        entity: &str,
        seed: impl FnOnce() -> Vec<Tag>,
    ) -> Option<&Live> {
        match self.map.get() {
            Some(map) => Some(map),
            None => {
                let built = self.build(catalog, entity, seed()).ok()?;
                Some(self.map.get_or_init(|| Box::new(built)))
            }
        }
    }

    /// `LivingEntity.collectEquipmentChanges` for the item modifiers: every
    /// slot, in `EquipmentSlot` order, whose item is not the one the map
    /// holds loses the old item's modifiers; then the changed slots, in the
    /// same order, take the new item's (`ItemStack.forEachModifier`: its
    /// `attribute_modifiers`, then its enchantments' `minecraft:attributes`
    /// effects from `enchantments`), unless the new stack is broken. Nothing
    /// is allocated when no slot changed.
    pub fn collect_equipment_changes(
        &mut self,
        catalog: &Arc<Catalog>,
        entity: &str,
        equipment: &Equipment,
        items: &Items,
        enchantments: &Enchantments,
        seed: impl FnOnce() -> Vec<Tag>,
    ) -> Result<EquipmentChanges> {
        let item = |slot: usize| equipment.get(slot);
        let mut changed = 0u8;
        for slot in 0..8 {
            let was = self.worn.as_ref().and_then(|w| w[slot].as_ref());
            // `LivingEntity.equipmentHasChanged`: `!ItemStack.matches`.
            let same = match (item(slot), was) {
                (Some(now), Some(was)) => now.matches(was),
                (now, was) => now.is_none() && was.is_none(),
            };
            if !same {
                changed |= 1 << slot;
            }
        }
        if changed == 0 {
            return Ok(EquipmentChanges::default());
        }
        let mut absorption = false;
        let mut seed = Some(seed);
        let mut worn = self.worn.take().unwrap_or_default();
        // `stopLocationBasedEffects`: the old items' modifiers go first.
        for slot in 0..8 {
            if changed & (1 << slot) == 0 {
                continue;
            }
            let (Some(map), Some(old)) = (self.map.get_mut(), worn[slot].take()) else {
                worn[slot] = None;
                continue;
            };
            absorption |= apply_item(map, &old, slot, items, enchantments, false)?;
        }
        for slot in 0..8 {
            if changed & (1 << slot) == 0 {
                continue;
            }
            worn[slot] = item(slot).cloned();
            let Some(new) = &worn[slot] else {
                continue;
            };
            // `collectEquipmentChanges` applies a stack's modifiers only
            // while it is not broken (`ItemStack.isBroken`).
            let max_damage = items.stack_max_damage(new);
            if max_damage > 0 && new.damage >= max_damage {
                continue;
            }
            if crate::item_attributes::attribute_modifiers(new, items).is_empty()
                && enchantments.modifier_rows(new).is_empty()
            {
                continue;
            }
            if self.map.get().is_none() {
                let seed = seed.take().map_or_else(Vec::new, |f| f());
                let built = self.build(catalog, entity, seed)?;
                self.map.get_or_init(|| Box::new(built));
            }
            if let Some(map) = self.map.get_mut() {
                absorption |= apply_item(map, new, slot, items, enchantments, true)?;
            }
        }
        self.worn = Some(worn);
        Ok(EquipmentChanges {
            changed: true,
            absorption,
        })
    }

    /// Writes what the map and the loaded entries say into a saved
    /// `attributes` list, by attribute id: `AttributeMap.pack`, permanent
    /// modifiers only (the item modifiers are transient).
    pub fn save_into(&self, list: &mut Vec<Tag>) {
        let mut put = |entry: Tag| {
            let id = text(entry.get("id"));
            let mut entry = Some(entry);
            // A load applies the last entry of an id, so a loaded duplicate cannot stay.
            list.retain_mut(|t| {
                if text(t.get("id")) != id {
                    return true;
                }
                entry.take().map(|entry| *t = entry).is_some()
            });
            list.extend(entry);
        };
        for entry in self.saved.iter().flat_map(|s| s.iter()) {
            put(entry.tag.clone());
        }
        if let Some(map) = self.map.get() {
            for entry in pack(map, true) {
                put(entry);
            }
        }
    }
}

/// Whether the equipment pass swapped any stacks and whether it
/// changed a modifier of the maximum absorption attribute.
#[derive(Default)]
pub struct EquipmentChanges {
    pub changed: bool,
    pub absorption: bool,
}

/// `ItemStack.forEachModifier(EquipmentSlot, ...)` of `stack` worn in `slot`,
/// each modifier put in the map (or, with `present` false, taken out).
fn apply_item(
    map: &mut Live,
    stack: &ItemStack,
    slot: usize,
    items: &Items,
    enchantments: &Enchantments,
    present: bool,
) -> Result<bool> {
    let mut absorption = false;
    let slot_name = horizon_items::equipment::SLOT_NAMES[slot];
    for horizon_items::item_data::ModifierRow {
        attribute,
        id,
        amount,
        operation,
        slot: group,
        coverage,
    } in crate::item_attributes::attribute_modifiers(stack, items).iter()
    {
        if modifier_applies_covered(group, coverage.as_ref(), slot_name) {
            absorption |= attribute == "minecraft:max_absorption";
            set_modifier(map, attribute, id, *amount, operation, present)?;
        }
    }
    // `EnchantmentHelper.forEachModifier`: an enchantment whose slot groups
    // cover the slot (`matchingSlot`) adds each of its `minecraft:attributes`
    // effects, the effect's id suffixed with the slot
    // (`EnchantmentAttributeEffect.getModifier`, `idForSlot`). Respiration's
    // `oxygen_bonus` and Depth Strider's `water_movement_efficiency` reach a
    // mob this way (horizon-rust/horizon#20780).
    for row in enchantments.modifier_rows(stack) {
        if modifier_applies(&row.slot, slot_name) {
            absorption |= row.attribute == "minecraft:max_absorption";
            let id = format!("{}/{slot_name}", row.id);
            set_modifier(
                map,
                &row.attribute,
                &id,
                row.amount,
                &row.operation,
                present,
            )?;
        }
    }
    Ok(absorption)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A catalog with one player attribute, bounded at `max`, and its map.
    fn player(id: &str, max: f64) -> Live {
        let bits = |v: f64| format!("{:016x}", v.to_bits());
        let catalog = Arc::new(
            Catalog::from_json(&serde_json::json!({
                "data_version": horizon_world::DATA_VERSION,
                "attributes": [{"id": id, "default": bits(20.0), "min": bits(1.0), "max": bits(max), "syncable": true}],
                "entities": {"minecraft:player": {id: bits(20.0)}},
            }))
            .unwrap(),
        );
        new_live(&catalog, "minecraft:player").unwrap()
    }

    #[test]
    fn reloading_an_entity_replaces_only_the_named_transient_modifier() {
        let name = "test:capacity";
        let entity = "minecraft:player";
        let catalog = player(name, 100.0).catalog().clone();
        let mut resident = LivingAttributes::default();
        for (id, amount) in [("test:changed", 3.0), ("test:kept", 5.0)] {
            let modifier = Modifier::new(id, amount, Operation::AddValue).unwrap();
            resident.keep_transient(name, id, Some(modifier));
        }
        let read = |live: &LivingAttributes| {
            live.read(&catalog, entity, name, ValueKind::Computed, Vec::new)
        };
        assert_eq!(read(&resident), Some(28.0));
        let mut incoming = LivingAttributes::default();
        let value = Modifier::new("test:changed", 7.0, Operation::AddValue).unwrap();
        incoming
            .edit(&catalog, entity, name, true, Vec::new, |v, o| {
                v.add_permanent(value, o)
            })
            .unwrap();
        let mut live = resident
            .reloaded(&incoming, &catalog, entity, Vec::new)
            .unwrap()
            .unwrap();
        assert_eq!(read(&live), Some(32.0));
        live.invalidate();
        assert_eq!(read(&live), Some(32.0));
    }

    #[test]
    fn a_player_reads_attribute_ids_without_a_namespace() {
        for id in ["scale", ":scale", "minecraft:scale"] {
            let mut live = player("minecraft:scale", 100.0);
            let saved = Tag::List(vec![Tag::compound([
                ("id", string(id)),
                ("base", Tag::Double(2f64.to_bits())),
            ])]);
            apply_saved(&mut live, Some(&saved)).unwrap();
            assert_eq!(live.computed_value_of("minecraft:scale").unwrap(), 2.0);
        }
    }

    /// arismoko/horizon#3728: with a mod's widened bounds, a base past vanilla's survives a
    /// save and a load; without them, the load clamps the base itself.
    #[test]
    fn a_saved_base_past_the_bounds_survives_only_with_them() {
        let id = "test:widened_health";
        let mut widened = player(id, 1e6);
        let key = widened.key(id).unwrap();
        let handle = widened.get_instance(Some(key)).unwrap().unwrap();
        widened
            .edit(&handle, |value, observer| {
                value.set_base_value(5000.0, observer)
            })
            .unwrap();
        let saved = Tag::List(pack(&widened, true));
        let mut reloaded = player(id, 1e6);
        apply_saved(&mut reloaded, Some(&saved)).unwrap();
        assert_eq!(reloaded.computed_value_of(id).unwrap(), 5000.0);
        let mut removed = player(id, 1024.0);
        apply_saved(&mut removed, Some(&saved)).unwrap();
        let key = removed.key(id).unwrap();
        assert_eq!(removed.value(Some(key), ValueKind::Base).unwrap(), 1024.0);
        let definition = removed.catalog().definition(id).unwrap();
        assert!(loaded_base(id, definition, f64::NAN).is_nan());
    }

    #[test]
    fn rebuilding_the_map_keeps_a_live_base_until_the_world_is_reopened() {
        let id = "test:widened_health";
        let entity = "minecraft:player";
        let catalog = player(id, 1024.0).catalog().clone();
        let read =
            |store: &LivingAttributes, kind| store.read(&catalog, entity, id, kind, Vec::new);
        let mut store = LivingAttributes::default();
        store
            .edit(&catalog, entity, id, true, Vec::new, |value, observer| {
                value.set_base_value(5000.0, observer)
            })
            .unwrap();
        store.invalidate();
        assert_eq!(read(&store, ValueKind::Base), Some(5000.0));
        assert_eq!(read(&store, ValueKind::Computed), Some(1024.0));

        let mut saved = Vec::new();
        store.save_into(&mut saved);
        let saved = Tag::List(saved);
        let mut reopened = LivingAttributes::default();
        reopened.load(Some(&saved), |_| true);
        assert_eq!(read(&reopened, ValueKind::Base), Some(1024.0));
        let widened = player(id, 1e6).catalog().clone();
        let mut with_mod = LivingAttributes::default();
        with_mod.load(Some(&saved), |_| true);
        assert_eq!(
            with_mod.read(&widened, entity, id, ValueKind::Base, Vec::new),
            Some(5000.0)
        );
    }

    /// arismoko/horizon#3728: a clamped saved base warns once per attribute in each load,
    /// and a second load warns again.
    #[test]
    fn a_clamped_base_warns_once_per_attribute_in_each_load() {
        let health = Definition::ranged(20.0, 1.0, 1024.0).unwrap();
        let armor = Definition::ranged(0.0, 0.0, 30.0).unwrap();
        let log = ClampLog::new();
        for load in 0..2 {
            log.begin_load();
            let first = loaded_base_in(&log, "minecraft:max_health", health, 5000.0);
            assert_eq!(first, (1024.0, true), "load {load}: the first clamp warns");
            let again = loaded_base_in(&log, "minecraft:max_health", health, 9000.0);
            assert_eq!(
                again,
                (1024.0, false),
                "load {load}: a duplicate is suppressed"
            );
            let other = loaded_base_in(&log, "minecraft:armor", armor, 100.0);
            assert_eq!(other, (30.0, true), "load {load}: another attribute warns");
            let kept = loaded_base_in(&log, "minecraft:max_health", health, 500.0);
            assert_eq!(kept, (500.0, false), "load {load}: a base in bounds stays");
        }
    }

    /// `AttributeMap.getInstance` (`decreaseAirSupply`'s `oxygen_bonus` read):
    /// the first call creates the instance at the supplier's base and persists
    /// its saved entry, later calls leave an edited instance alone, a type
    /// without the attribute creates nothing and builds no map, and the entry
    /// survives a save and reload.
    #[test]
    fn an_ensured_instance_is_created_once_and_survives_a_reload() {
        let bits = |v: f64| format!("{:016x}", v.to_bits());
        let catalog = Arc::new(
            Catalog::from_json(&serde_json::json!({
                "data_version": horizon_world::DATA_VERSION,
                "attributes": [{"id": "minecraft:oxygen_bonus", "default": bits(0.0), "min": bits(0.0), "max": bits(1024.0), "syncable": true}],
                "entities": {
                    "minecraft:pillager": {"minecraft:oxygen_bonus": bits(0.0)},
                    "minecraft:pig": {},
                },
            }))
            .unwrap(),
        );
        let saved_oxygen = |live: &LivingAttributes| -> Vec<Tag> {
            let mut list = Vec::new();
            live.save_into(&mut list);
            list.into_iter()
                .filter(|e| text(e.get("id")).as_deref() == Some("minecraft:oxygen_bonus"))
                .collect()
        };

        // A mob that never lost air: no map built, nothing saved.
        let untouched = LivingAttributes::default();
        assert!(untouched.built().is_none());
        assert!(saved_oxygen(&untouched).is_empty());

        // The first drowning tick's read creates the entry at the base value.
        let mut live = LivingAttributes::default();
        assert!(live.ensure_instance(
            &catalog,
            "minecraft:pillager",
            "minecraft:oxygen_bonus",
            Vec::new,
        ));
        let created = saved_oxygen(&live);
        assert_eq!(created.len(), 1, "one saved oxygen_bonus entry");
        assert_eq!(float(created[0].get("base")), Some(0.0));
        assert!(created[0].get("modifiers").is_none());

        // A later write's base is not reset by ensuring again.
        live.edit(
            &catalog,
            "minecraft:pillager",
            "minecraft:oxygen_bonus",
            false,
            Vec::new,
            |value, observer| value.set_base_value(2.5, observer),
        )
        .unwrap();
        assert!(live.ensure_instance(
            &catalog,
            "minecraft:pillager",
            "minecraft:oxygen_bonus",
            Vec::new,
        ));
        assert_eq!(
            live.read(
                &catalog,
                "minecraft:pillager",
                "minecraft:oxygen_bonus",
                ValueKind::Computed,
                Vec::new,
            ),
            Some(2.5),
        );

        // The saved entry reloads: a fresh map takes it and saves it back.
        let mut reloaded = LivingAttributes::default();
        reloaded.load(Some(&Tag::List(saved_oxygen(&live))), |_| true);
        let again = saved_oxygen(&reloaded);
        assert_eq!(again.len(), 1, "the entry survives the reload");
        assert_eq!(float(again[0].get("base")), Some(2.5));
        assert_eq!(
            reloaded.read(
                &catalog,
                "minecraft:pillager",
                "minecraft:oxygen_bonus",
                ValueKind::Computed,
                Vec::new,
            ),
            Some(2.5),
        );

        // A type whose supplier lacks the attribute gets no instance, no map
        // and no entry, and neither does an unknown attribute name.
        for (entity, name) in [
            ("minecraft:pig", "minecraft:oxygen_bonus"),
            ("minecraft:pillager", "minecraft:not_an_attribute"),
        ] {
            let mut live = LivingAttributes::default();
            assert!(!live.ensure_instance(&catalog, entity, name, Vec::new));
            assert!(live.built().is_none(), "{entity}/{name}: no map built");
            assert!(saved_oxygen(&live).is_empty());
        }
    }

    /// Held items apply their main-hand and off-hand modifiers (arismoko/horizon#4118, arismoko/horizon#4777).
    #[test]
    fn equipment_modifiers_follow_their_slot_group() {
        assert!(modifier_applies("mainhand", "mainhand"));
        assert!(modifier_applies("hand", "mainhand"));
        assert!(modifier_applies("any", "mainhand"));
        assert!(!modifier_applies("armor", "mainhand"));
        assert!(!modifier_applies("mainhand", "head"));
        assert!(modifier_applies("armor", "chest"));
        assert!(!modifier_applies("hand", "feet"));
        assert!(modifier_applies("offhand", "offhand"));
        assert!(modifier_applies("hand", "offhand"));
        assert!(modifier_applies("any", "offhand"));
        assert!(!modifier_applies("armor", "offhand"));
        assert!(!modifier_applies("mainhand", "offhand"));
        assert!(!modifier_applies("offhand", "mainhand"));
        // The body and saddle slots are not armor (`EquipmentSlotGroup.ARMOR`).
        assert!(modifier_applies("body", "body"));
        assert!(modifier_applies("saddle", "saddle"));
        assert!(!modifier_applies("armor", "body"));
        assert!(modifier_applies("any", "saddle"));

        let offhand = std::collections::BTreeSet::from([
            horizon_core::equipment_slot::EquipmentSlot::OffHand,
        ]);
        assert!(modifier_applies_covered(
            "curios:ring",
            Some(&offhand),
            "offhand"
        ));
        assert!(!modifier_applies_covered(
            "curios:ring",
            Some(&offhand),
            "mainhand"
        ));
        assert!(modifier_applies_covered("curios:ring", None, "mainhand"));
        assert!(modifier_applies_covered("curios:ring", None, "offhand"));

        // Vanilla groups keep vanilla rules even with explicit coverage.
        assert!(modifier_applies_covered(
            "mainhand",
            Some(&offhand),
            "mainhand"
        ));
        assert!(!modifier_applies_covered(
            "mainhand",
            Some(&offhand),
            "offhand"
        ));

        let empty = std::collections::BTreeSet::new();
        assert!(!modifier_applies_covered(
            "curios:ring",
            Some(&empty),
            "mainhand"
        ));
        assert!(!modifier_applies_covered(
            "curios:ring",
            Some(&empty),
            "offhand"
        ));
    }
}
