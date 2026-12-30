//! Load-owned declarations and resolved mappings for registration-slot keys.
use crate::parts::{Lookup, installed_field, static_name};
use crate::{
    BlockEntityTypeKey, BlockKey, DimensionKey, EffectKey, EnchantmentKey, EntityTypeKey, FluidKey,
    ItemKey, MenuKey,
};

impl BlockKey {
    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn from_slot(slot: u32) -> Result<Self, &'static str> {
        let known =
            crate::parts::registration_membership(crate::parts::RegistrationKeyKind::Block, slot)
                .unwrap_or_else(|| {
                    resolved_block_keys()
                        .get()
                        .map(|blocks| &blocks.names)
                        .unwrap_or(&crate::parts::requested_keys().blocks)
                        .id(slot)
                        .is_some()
                });
        known.then_some(Self(slot)).ok_or("unknown BlockKey slot")
    }
}

impl FluidKey {
    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn from_slot(slot: u32) -> Result<Self, &'static str> {
        let known =
            crate::parts::registration_membership(crate::parts::RegistrationKeyKind::Fluid, slot)
                .unwrap_or_else(|| {
                    (crate::parts::resolved_fluids()
                        .get()
                        .unwrap_or(&crate::parts::requested_keys().fluids))
                    .id(slot)
                    .is_some()
                });
        known.then_some(Self(slot)).ok_or("unknown FluidKey slot")
    }
}

impl ItemKey {
    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn from_slot(slot: u32) -> Result<Self, &'static str> {
        let known =
            crate::parts::registration_membership(crate::parts::RegistrationKeyKind::Item, slot)
                .unwrap_or_else(|| {
                    (resolved_items()
                        .get()
                        .unwrap_or(&crate::parts::requested_keys().items))
                    .id(slot)
                    .is_some()
                });
        known.then_some(Self(slot)).ok_or("unknown ItemKey slot")
    }
}

pub(crate) fn resolved_items()
-> Lookup<std::sync::OnceLock<horizon_mod_runtime::registry_keys::Names>> {
    static EMPTY: std::sync::OnceLock<horizon_mod_runtime::registry_keys::Names> =
        std::sync::OnceLock::new();
    installed_field(&EMPTY, |installed| &installed.resolved_items)
}

type Names = horizon_mod_runtime::registry_keys::Names;

/// Ids in `next` that `published` does not cover, in `next` entry order.
fn uncovered_ids<'a>(published: &Names, next: &'a Names) -> Vec<&'a str> {
    next.entries
        .iter()
        .map(|entry| entry.id.as_str())
        .filter(|id| !published.slots.contains_key(*id))
        .collect()
}

fn already_resolved(kind: &str, id: &str) -> String {
    format!("{kind} registry already resolved without {id}")
}

/// Publishes `next`, or keeps the first table when it already covers every id in `next`.
/// A second table holding new ids is refused, naming each one, and nothing changes.
fn publish_once<E>(
    table: Lookup<std::sync::OnceLock<Names>>,
    next: Names,
    mut error: impl FnMut(&str) -> E,
) -> Result<(), Vec<E>> {
    if let Some(published) = table.get() {
        let missing = uncovered_ids(published, &next);
        return if missing.is_empty() {
            Ok(())
        } else {
            Err(missing.into_iter().map(&mut error).collect())
        };
    }
    match table.set(next) {
        Ok(()) => Ok(()),
        Err(next) => {
            let published = table
                .get()
                .expect("set fails only once a table is published");
            let missing = uncovered_ids(published, &next);
            if missing.is_empty() {
                Ok(())
            } else {
                Err(missing.into_iter().map(&mut error).collect())
            }
        }
    }
}

/// Complete the load-owned item table with all registry entries, preserving requested slots.
/// Missing forward references are refused before publishing any keys.
pub fn resolve_items<'a>(
    ids: impl IntoIterator<Item = &'a str>,
) -> Result<(), Vec<crate::parts::ItemKeyError>> {
    let items = resolved_items();
    let requests = crate::parts::requested_keys();
    let ids: Vec<&str> = ids.into_iter().collect();
    let names = match requests.items.complete(ids.iter().copied(), |mod_id, id| {
        crate::parts::ItemKeyError {
            mod_id,
            id: id.to_owned(),
        }
    }) {
        Ok(names) => names,
        Err(errors) => {
            // A repeat resolution checks the supplied ids against the
            // published table: a shorter covered list is accepted even when
            // it omits a mod-requested item, and a supplied id the first
            // table does not cover is named instead of the omitted request.
            let Some(published) = items.get() else {
                return Err(errors);
            };
            let missing: Vec<crate::parts::ItemKeyError> = ids
                .iter()
                .copied()
                .filter(|id| !published.slots.contains_key(*id))
                .map(|id| crate::parts::ItemKeyError {
                    mod_id: "horizon",
                    id: id.to_owned(),
                })
                .collect();
            return if missing.is_empty() {
                Ok(())
            } else {
                Err(missing)
            };
        }
    };
    publish_once(items, names, |id| crate::parts::ItemKeyError {
        mod_id: "horizon",
        id: id.to_owned(),
    })
}

pub(crate) fn resolved_block_keys()
-> Lookup<std::sync::OnceLock<std::sync::Arc<horizon_mod_runtime::block_definitions::Blocks>>> {
    static EMPTY: std::sync::OnceLock<
        std::sync::Arc<horizon_mod_runtime::block_definitions::Blocks>,
    > = std::sync::OnceLock::new();
    installed_field(&EMPTY, |installed| &installed.resolved_blocks)
}

/// What the start stops with when mod `mod_id` asks for a block that isn't there: by then others know of the
/// mod, so it can't be left out any more.
fn unknown_block(mod_id: &'static str, id: &str) -> String {
    match id.split_once(':') {
        Some((namespace, _)) if namespace != "minecraft" && namespace != mod_id => format!(
            "mod {mod_id} needs the block {id}, which no installed mod adds: install the mod that adds it \
             (likely {namespace}), or remove {mod_id}"
        ),
        _ => format!("mod {mod_id} requested unknown block {id}"),
    }
}

/// Publish completed identities and immutable definitions together before constructing mesh tables.
/// World-number mappings remain owning-thread data.
pub fn resolve_block_keys<'a>(
    ids: impl IntoIterator<Item = &'a str>,
    definition: impl FnMut(
        &str,
    )
        -> Result<horizon_mod_runtime::block_definitions::BlockDefinition, String>,
) -> Result<(), Vec<String>> {
    // A resolver may run arbitrary host code. Always publish back to the
    // installation whose requests supplied the slots.
    let table = resolved_block_keys();
    let names = crate::parts::requested_keys()
        .blocks
        .complete(ids, unknown_block)?;
    if let Some(published) = table.get() {
        let missing = uncovered_ids(&published.names, &names);
        return if missing.is_empty() {
            Ok(())
        } else {
            Err(missing
                .into_iter()
                .map(|id| already_resolved("block", id))
                .collect())
        };
    }
    let blocks = horizon_mod_runtime::block_definitions::Blocks::prepare(names, definition)?;
    match table.set(std::sync::Arc::new(blocks)) {
        Ok(()) => Ok(()),
        Err(blocks) => {
            let published = table
                .get()
                .expect("set fails only once a table is published");
            let missing = uncovered_ids(&published.names, &blocks.names);
            if missing.is_empty() {
                Ok(())
            } else {
                Err(missing
                    .into_iter()
                    .map(|id| already_resolved("block", id))
                    .collect())
            }
        }
    }
}

/// Find a block in the completed registry without allocating at a hook boundary.
pub fn block_key(id: &str) -> Option<BlockKey> {
    Some(BlockKey(*resolved_block_keys().get()?.names.slots.get(id)?))
}

/// Retain the immutable definitions published with completed block identities.
pub fn block_definitions() -> Option<std::sync::Arc<horizon_mod_runtime::block_definitions::Blocks>>
{
    resolved_block_keys().get().cloned()
}

/// Find an item in the completed registry without allocating at a hook boundary.
pub fn item_key(id: &str) -> Option<ItemKey> {
    Some(ItemKey(*resolved_items().get()?.slots.get(id)?))
}

/// Resolve a typed identifier at a load boundary without formatting it as a string.
pub fn item_key_by_identifier(id: &crate::Identifier) -> Option<ItemKey> {
    Some(ItemKey(*resolved_items().get()?.identifiers.get(id)?))
}

/// Entity types use the same requested-slot and immutable resolved-table lifecycle as items.
pub(crate) fn resolved_entity_types()
-> Lookup<std::sync::OnceLock<horizon_mod_runtime::registry_keys::Names>> {
    static EMPTY: std::sync::OnceLock<horizon_mod_runtime::registry_keys::Names> =
        std::sync::OnceLock::new();
    installed_field(&EMPTY, |installed| &installed.resolved_entity_types)
}
/// Menus live on the installed `Parts` table so parallel fixtures and successive
/// installations do not leak or reorder each other's menu keys.
pub(crate) fn resolved_menus() -> impl std::ops::Deref<Target = std::sync::RwLock<Option<Names>>> {
    static FALLBACK: std::sync::LazyLock<
        std::sync::RwLock<Option<horizon_mod_runtime::registry_keys::Names>>,
    > = std::sync::LazyLock::new(|| std::sync::RwLock::new(None));
    installed_field(&*FALLBACK, |installed| &installed.resolved_menus)
}
pub(crate) static ENCHANTMENTS: std::sync::LazyLock<
    std::sync::RwLock<Option<horizon_mod_runtime::registry_keys::Names>>,
> = std::sync::LazyLock::new(|| std::sync::RwLock::new(None));

/// Builds the next ordered table on a copy of `names`: ids keep their slots,
/// the order lists exactly `ids`, and an invalid id refuses the whole list
/// without the copy ever reaching the live table.
fn ordered_candidate<'a>(
    mut names: Names,
    ids: impl IntoIterator<Item = &'a str>,
    kind: &str,
) -> Result<Names, Vec<String>> {
    let mut order = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for id in ids {
        if !seen.insert(id) {
            continue;
        }
        let slot = names
            .request("horizon", id)
            .map_err(|error| vec![format!("invalid {kind} registry key {id:?}: {error}")])?;
        order.push(slot);
    }
    names.order = order;
    Ok(names)
}

fn ordered_keys<K>(
    table: &std::sync::RwLock<Option<horizon_mod_runtime::registry_keys::Names>>,
    key: impl Fn(u32) -> K,
) -> Vec<K> {
    let order = table
        .read()
        .ok()
        .and_then(|names| names.as_ref().map(|names| names.order.clone()))
        .unwrap_or_default();
    order.into_iter().map(key).collect()
}

fn ordered_id(
    table: &std::sync::RwLock<Option<horizon_mod_runtime::registry_keys::Names>>,
    slot: u32,
) -> Option<String> {
    table.read().ok()?.as_ref()?.id(slot).map(str::to_owned)
}

#[cfg(any(not(target_arch = "wasm32"), test))]
fn ordered_slot_is_live(
    table: &std::sync::RwLock<Option<horizon_mod_runtime::registry_keys::Names>>,
    slot: u32,
) -> bool {
    table
        .read()
        .ok()
        .and_then(|table| table.as_ref().map(|names| names.id(slot).is_some()))
        .unwrap_or(false)
}

/// Complete the built-in entity-type registry in `ids`' registration order.
pub fn resolve_entity_types<'a>(ids: impl IntoIterator<Item = &'a str>) -> Result<(), Vec<String>> {
    let table = resolved_entity_types();
    let names = crate::parts::requested_keys()
        .entity_types
        .complete(ids, |mod_id, id| {
            format!("mod {mod_id} requested unknown entity type {id}")
        })?;
    publish_once(table, names, |id| already_resolved("entity type", id))
}

/// Complete the built-in menu registry in `ids`' registration order. A later list the
/// table already covers keeps the table; one with new ids extends it and sets the order.
pub fn resolve_menus<'a>(ids: impl IntoIterator<Item = &'a str>) -> Result<(), Vec<String>> {
    let menus = resolved_menus();
    let mut table = menus.write().unwrap_or_else(|error| error.into_inner());
    let candidate = ordered_candidate(table.clone().unwrap_or_default(), ids, "menu")?;
    if table
        .as_ref()
        .is_none_or(|published| !uncovered_ids(published, &candidate).is_empty())
    {
        *table = Some(candidate);
    }
    Ok(())
}

/// Complete the data-loaded enchantment registry in `ids`' registry order.
pub fn resolve_enchantments<'a>(ids: impl IntoIterator<Item = &'a str>) -> Result<(), Vec<String>> {
    let mut table = ENCHANTMENTS
        .write()
        .unwrap_or_else(|error| error.into_inner());
    let candidate = ordered_candidate(table.clone().unwrap_or_default(), ids, "enchantment")?;
    *table = Some(candidate);
    Ok(())
}

/// Every block key in vanilla's registry order, mod blocks after vanilla's.
pub fn block_keys() -> Vec<BlockKey> {
    let order = resolved_block_keys()
        .get()
        .map_or_else(Vec::new, |blocks| blocks.names.order.clone());
    order.into_iter().map(BlockKey).collect()
}

/// Every item key in vanilla's registry order, mod items after vanilla's.
pub fn item_keys() -> Vec<ItemKey> {
    resolved_items()
        .get()
        .map_or_else(Vec::new, |names| names.order.clone())
        .into_iter()
        .map(ItemKey)
        .collect()
}

/// Resolve an entity type without materializing an owned name at a read boundary.
pub fn resolved_entity_type_key(id: &str) -> Option<EntityTypeKey> {
    if !id.contains(':') {
        return resolved_entity_type_key_parts(&["minecraft:", id]);
    }
    let table = resolved_entity_types();
    let names = table.get()?;
    Some(EntityTypeKey(*names.slots.get(id)?))
}

/// Resolve a composed engine name (notably boat/raft types) without heap formatting.
pub fn resolved_entity_type_key_parts(parts: &[&str]) -> Option<EntityTypeKey> {
    let table = resolved_entity_types();
    let names = table.get()?;
    names.slots.iter().find_map(|(name, slot)| {
        name.bytes()
            .eq(parts.iter().flat_map(|part| part.bytes()))
            .then_some(EntityTypeKey(*slot))
    })
}

/// Every built-in entity-type key in registry order.
pub fn entity_type_keys() -> Vec<EntityTypeKey> {
    resolved_entity_types()
        .get()
        .map_or_else(Vec::new, |names| {
            names
                .order
                .iter()
                .map(|slot| EntityTypeKey(*slot))
                .collect()
        })
}

/// Every built-in menu key in registry order.
pub fn menu_keys() -> Vec<MenuKey> {
    ordered_keys(&resolved_menus(), MenuKey)
}

/// Every loaded enchantment key in registry order.
pub fn enchantment_keys() -> Vec<EnchantmentKey> {
    ordered_keys(&ENCHANTMENTS, EnchantmentKey)
}

impl EntityTypeKey {
    /// Validate an incoming slot against the built-in registry, not a world's mapping.
    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn from_slot(slot: u32) -> Result<Self, &'static str> {
        crate::parts::registration_membership(crate::parts::RegistrationKeyKind::EntityType, slot)
            .unwrap_or_else(|| {
                resolved_entity_types()
                    .get()
                    .is_some_and(|names| names.id(slot).is_some())
            })
            .then_some(Self(slot))
            .ok_or("unknown EntityTypeKey slot")
    }
}

impl MenuKey {
    /// Validate an incoming slot against the built-in registry, not a world's mapping.
    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn from_slot(slot: u32) -> Result<Self, &'static str> {
        ordered_slot_is_live(&resolved_menus(), slot)
            .then_some(Self(slot))
            .ok_or("unknown MenuKey slot")
    }
}

impl EnchantmentKey {
    /// Validate an incoming slot against the loaded registry, not a world's mapping.
    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn from_slot(slot: u32) -> Result<Self, &'static str> {
        ordered_slot_is_live(&ENCHANTMENTS, slot)
            .then_some(Self(slot))
            .ok_or("unknown EnchantmentKey slot")
    }
}

/// The canonical name of a built-in entity-type key, for diagnostics.
pub fn entity_type_key_id(key: EntityTypeKey) -> Option<String> {
    crate::parts::registration_name(crate::parts::RegistrationKeyKind::EntityType, key.0)
        .or_else(|| resolved_entity_types().get()?.id(key.0).map(str::to_owned))
}

/// The canonical name of a built-in menu key, for diagnostics.
pub fn menu_key_id(key: MenuKey) -> Option<String> {
    ordered_id(&resolved_menus(), key.0)
}

/// The canonical name of a loaded enchantment key, for diagnostics.
pub fn enchantment_key_id(key: EnchantmentKey) -> Option<String> {
    ordered_id(&ENCHANTMENTS, key.0)
}

impl EffectKey {
    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn from_slot(slot: u32) -> Result<Self, &'static str> {
        let known =
            crate::parts::registration_membership(crate::parts::RegistrationKeyKind::Effect, slot)
                .unwrap_or_else(|| {
                    (crate::parts::resolved_effects()
                        .get()
                        .map_or(&crate::parts::requested_keys().effects, |effects| {
                            &effects.names
                        }))
                    .id(slot)
                    .is_some()
                });
        known.then_some(Self(slot)).ok_or("unknown EffectKey slot")
    }
}

impl BlockEntityTypeKey {
    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn from_slot(slot: u32) -> Result<Self, &'static str> {
        let known = crate::parts::registration_membership(
            crate::parts::RegistrationKeyKind::BlockEntityType,
            slot,
        )
        .unwrap_or_else(|| {
            (crate::parts::resolved_block_entity_types()
                .get()
                .unwrap_or(&crate::parts::requested_keys().block_entity_types))
            .id(slot)
            .is_some()
        });
        known
            .then_some(Self(slot))
            .ok_or("unknown BlockEntityTypeKey slot")
    }
}

impl DimensionKey {
    /// `minecraft:overworld`.
    pub const OVERWORLD: Self = Self(0);
    /// `minecraft:the_nether`.
    pub const NETHER: Self = Self(1);
    /// `minecraft:the_end`.
    pub const END: Self = Self(2);

    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn from_slot(slot: u32) -> Result<Self, &'static str> {
        let key = Self(slot);
        dimension_id(key).ok_or("unknown DimensionKey slot")?;
        Ok(key)
    }
}

/// The key of dimension `id`, numbering it when the game meets it for the first time.
pub fn dimension_key(id: &str) -> DimensionKey {
    DimensionKey(horizon_mod_runtime::registry_keys::dimension_slot(id))
}

/// The name of a dimension's key, None for a slot the game never gave out.
pub fn dimension_id(key: DimensionKey) -> Option<&'static str> {
    horizon_mod_runtime::registry_keys::dimension_id(key.0)
}

/// Look up an already-issued dimension key without minting a slot for unknown names.
pub(crate) fn existing_dimension_slot(id: &crate::Identifier) -> Option<u32> {
    let mut slot = 0;
    while let Some(name) = horizon_mod_runtime::registry_keys::dimension_id(slot) {
        if name.split_once(':') == Some((id.namespace(), id.path())) {
            return Some(slot);
        }
        slot = slot.checked_add(1)?;
    }
    None
}

// no wire: process-local registration diagnostic retains a static hook or mod identity.
/// A fluid requested by a mod but absent from the completed registry.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnknownFluid {
    /// Mod that requested the fluid.
    pub mod_id: &'static str,
    /// Canonical fluid identifier.
    pub id: String,
}

impl std::fmt::Display for UnknownFluid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "mod {} requested unknown fluid {}", self.mod_id, self.id)
    }
}

/// The fluid ids the loaded mods declared with `declare_fluid` /
/// `declare_world_fluid` (tank-only fluids included): in vanilla every
/// declared fluid is in the fluid registry, so a fluid tag may name them
/// even though no export lists them.
pub fn declared_fluid_ids() -> Vec<String> {
    crate::parts::requested_keys()
        .declared_fluids
        .keys()
        .cloned()
        .collect()
}

/// Resolve fluid requests against the loaded behavior registry.
pub fn resolve_fluids(ids: &[&str], world_fluids: &[&str]) -> Result<(), Vec<UnknownFluid>> {
    let requests = crate::parts::requested_keys();
    let mut names = requests.fluids.clone();
    let mut errors = Vec::new();
    for entry in &names.entries {
        if !ids.contains(&entry.id.as_str()) && !requests.declared_fluids.contains_key(&entry.id) {
            errors.extend(entry.mods.iter().map(|mod_id| UnknownFluid {
                mod_id,
                id: entry.id.clone(),
            }));
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    for id in ids {
        names
            .request("horizon", id)
            .expect("registry owns valid ids");
    }
    for (slot, entry) in names.entries.iter().enumerate() {
        names
            .utf16_slots
            .insert(entry.id.encode_utf16().collect(), slot as u32);
        if let Some(path) = entry.id.strip_prefix("minecraft:") {
            names
                .utf16_slots
                .insert(path.encode_utf16().collect(), slot as u32);
        }
    }
    names.world_fluids = world_fluids
        .iter()
        .map(|name| names.slots.get(*name).copied())
        .collect();
    // A second resolution keeps the first table only when it covers every id
    // and every world-fluid mapping; anything it would drop is named.
    let check = |published: &Names, next: &Names| -> Vec<UnknownFluid> {
        let mut missing: Vec<&str> = uncovered_ids(published, next);
        for (index, slot) in next.world_fluids.iter().enumerate() {
            let Some(slot) = slot else { continue };
            let Some(id) = next.id(*slot) else { continue };
            let covered = published
                .world_fluids
                .get(index)
                .copied()
                .flatten()
                .is_some_and(|published_slot| published.id(published_slot) == Some(id));
            if !covered && !missing.contains(&id) {
                missing.push(id);
            }
        }
        missing
            .into_iter()
            .map(|id| UnknownFluid {
                mod_id: "horizon",
                id: id.to_owned(),
            })
            .collect()
    };
    let table = crate::parts::resolved_fluids();
    if let Some(published) = table.get() {
        let errors = check(published, &names);
        return if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        };
    }
    match table.set(names) {
        Ok(()) => Ok(()),
        Err(names) => {
            let published = table
                .get()
                .expect("set fails only once a table is published");
            let errors = check(published, &names);
            if errors.is_empty() {
                Ok(())
            } else {
                Err(errors)
            }
        }
    }
}

/// Resolve an engine fluid kind through the load-owned mapping.
pub fn world_fluid_key(index: usize) -> Option<FluidKey> {
    crate::parts::resolved_fluids()
        .get()?
        .world_fluids
        .get(index)
        .copied()
        .flatten()
        .map(FluidKey)
}

/// Find a fluid key at a data-loading boundary; a bare name means `minecraft:`.
pub fn fluid_key(id: &str) -> Option<FluidKey> {
    let table = crate::parts::resolved_fluids();
    let names = table.get()?;
    let slot = if id.contains(':') {
        names.slots.get(id)
    } else {
        names.slots.get(&format!("minecraft:{id}"))
    };
    Some(FluidKey(*slot?))
}

/// Resolve an NBT UTF-16 fluid name without allocating.
pub fn fluid_key_utf16(id: &[u16]) -> Option<FluidKey> {
    Some(FluidKey(
        *crate::parts::resolved_fluids().get()?.utf16_slots.get(id)?,
    ))
}

/// The canonical registry name of a resolved fluid key.
pub fn fluid_id(key: FluidKey) -> Option<&'static str> {
    crate::parts::resolved_fluids()
        .get()?
        .id(key.0)
        .map(static_name)
}

/// The load-owned slot index of a fluid key.
pub fn fluid_slot(key: FluidKey) -> u32 {
    key.0
}

/// Resolve all block entity types after registration and content loading.
pub fn resolve_block_entity_types<'a, T>(
    ids: impl IntoIterator<Item = &'a str>,
    resolve: impl FnMut(&str) -> Option<T>,
) -> Result<(), Vec<String>> {
    let table = crate::parts::resolved_block_entity_types();
    let names = horizon_mod_runtime::registry_keys::resolve_block_entity_types(
        &crate::parts::requested_keys().block_entity_types,
        ids,
        resolve,
    )?;
    publish_once(table, names, |id| already_resolved("block entity type", id))
}

/// Lookup an engine-owned name after the registry is resolved.
pub fn block_entity_type_key(id: &str) -> Option<BlockEntityTypeKey> {
    Some(BlockEntityTypeKey(
        *crate::parts::resolved_block_entity_types()
            .get()?
            .slots
            .get(id)?,
    ))
}

/// Canonical name of a load-owned block entity type slot.
pub fn block_entity_type_name(key: BlockEntityTypeKey) -> Option<&'static str> {
    crate::parts::resolved_block_entity_types()
        .get()
        .unwrap_or(&crate::parts::requested_keys().block_entity_types)
        .id(key.0)
        .map(static_name)
}

pub(crate) fn block_entity_type_display_name(key: BlockEntityTypeKey) -> String {
    crate::parts::registration_name(crate::parts::RegistrationKeyKind::BlockEntityType, key.0)
        .or_else(|| block_entity_type_name(key).map(str::to_owned))
        .unwrap_or_else(|| "<invalid>".into())
}

/// Resolve requested effects once, after every mod's content has been registered.
pub fn resolve_effects<'a>(
    ids: impl IntoIterator<Item = &'a str>,
    resolve: impl FnMut(&str) -> Option<usize>,
) -> Result<(), Vec<String>> {
    let table = crate::parts::resolved_effects();
    let effects = horizon_mod_runtime::registry_keys::resolve_effects(
        &crate::parts::requested_keys().effects,
        ids,
        resolve,
    )
    .map_err(|errors| {
        errors
            .into_iter()
            .map(|error| error.to_string())
            .collect::<Vec<_>>()
    })?;
    // A second resolution keeps the first table only when it covers every id
    // at the same engine index; new ids and moved indices are named.
    let check = |published: &horizon_mod_runtime::registry_keys::Effects,
                 next: &horizon_mod_runtime::registry_keys::Effects|
     -> Vec<String> {
        let mut errors: Vec<String> = uncovered_ids(&published.names, &next.names)
            .into_iter()
            .map(|id| already_resolved("effect", id))
            .collect();
        for entry in &next.names.entries {
            let Some(&published_slot) = published.names.slots.get(&entry.id) else {
                continue;
            };
            let next_slot = next.names.slots[&entry.id];
            let old = published.indices.get(published_slot as usize);
            let new = next.indices.get(next_slot as usize);
            if old != new {
                errors.push(format!(
                    "effect registry already resolved with {} at index {}, not {}",
                    entry.id,
                    old.map_or_else(|| "none".to_owned(), usize::to_string),
                    new.map_or_else(|| "none".to_owned(), usize::to_string),
                ));
            }
        }
        errors
    };
    if let Some(published) = table.get() {
        let errors = check(published, &effects);
        return if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        };
    }
    match table.set(effects) {
        Ok(()) => Ok(()),
        Err(effects) => {
            let published = table
                .get()
                .expect("set fails only once a table is published");
            let errors = check(published, &effects);
            if errors.is_empty() {
                Ok(())
            } else {
                Err(errors)
            }
        }
    }
}

/// Resolve an effect operation to its load-owned engine registry index.
pub fn effect_index(key: EffectKey) -> Option<usize> {
    crate::parts::resolved_effects()
        .get()?
        .indices
        .get(key.0 as usize)
        .copied()
}

/// Canonical diagnostic name, unavailable until the process effect registry is resolved.
pub fn effect_id(key: EffectKey) -> Option<&'static str> {
    crate::parts::resolved_effects()
        .get()?
        .names
        .id(key.0)
        .map(static_name)
}

/// Canonical diagnostic name of a trusted, load-owned slot, independent of world resolution.
pub fn block_id(key: BlockKey) -> Option<&'static str> {
    resolved_block_keys()
        .get()
        .map(|blocks| &blocks.names)
        .unwrap_or(&crate::parts::requested_keys().blocks)
        .id(key.0)
        .map(static_name)
}

/// Canonical diagnostic name retained by an item registration slot.
pub fn item_id(key: ItemKey) -> Option<&'static str> {
    resolved_items()
        .get()
        .unwrap_or(&crate::parts::requested_keys().items)
        .id(key.0)
        .map(static_name)
}

/// Find an effect by its full registry name in the completed registry, without allocating.
pub fn effect_key(id: &str) -> Option<EffectKey> {
    Some(EffectKey(
        *crate::parts::resolved_effects()
            .get()?
            .names
            .slots
            .get(id)?,
    ))
}

/// The API key for an engine registry index, also for entries not explicitly requested by mods.
pub fn effect_key_by_index(index: usize) -> Option<EffectKey> {
    crate::parts::resolved_effects()
        .get()?
        .keys
        .get(index)
        .copied()
        .map(EffectKey)
}

static EFFECT_OWNERS: std::sync::LazyLock<
    std::sync::RwLock<std::collections::HashMap<u32, &'static str>>,
> = std::sync::LazyLock::new(|| std::sync::RwLock::new(std::collections::HashMap::new()));

/// Record the declaring mod's `[mod] id` for a content-mod effect key so
/// `Hooks::apply_effect_tick` routes only to that mod.
pub fn set_effect_owner(key: EffectKey, owner: &'static str) {
    EFFECT_OWNERS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.0, owner);
}

/// The declaring mod's `[mod] id` for `key`, if recorded.
pub fn effect_owner(key: EffectKey) -> Option<&'static str> {
    EFFECT_OWNERS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key.0)
        .copied()
}

thread_local! {
    static ACTIVE_TICK_EFFECTS: std::cell::RefCell<Vec<EffectKey>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

// no wire: host-side RAII guard for thread-local active effect scoping; never crosses to a guest.
/// RAII guard restoring the previous thread-local active effect list on drop.
#[non_exhaustive]
pub struct ActiveTickEffectsGuard {
    previous: Vec<EffectKey>,
}

impl Drop for ActiveTickEffectsGuard {
    fn drop(&mut self) {
        let previous = std::mem::take(&mut self.previous);
        ACTIVE_TICK_EFFECTS.with(|slot| *slot.borrow_mut() = previous);
    }
}

/// Scope the holder's active effects on the current thread during `apply_effect_tick` so
/// `ApplyEffectTickEvent::has_effect` can query them without changing the event's wire layout.
pub fn scope_active_tick_effects(effects: &[EffectKey]) -> ActiveTickEffectsGuard {
    let previous = ACTIVE_TICK_EFFECTS.with(|slot| {
        let mut slot = slot.borrow_mut();
        std::mem::replace(&mut *slot, effects.to_vec())
    });
    ActiveTickEffectsGuard { previous }
}

/// Whether `effect` is active on the current ticking holder.
pub(crate) fn active_tick_has_effect(effect: EffectKey) -> bool {
    ACTIVE_TICK_EFFECTS.with(|slot| slot.borrow().contains(&effect))
}

impl crate::BoolGameRuleKey {
    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn from_slot(slot: u32) -> Result<Self, &'static str> {
        let known = crate::parts::registration_membership(
            crate::parts::RegistrationKeyKind::GameRule(
                horizon_mod_runtime::registry_keys::GameRuleKind::Bool,
            ),
            slot,
        )
        .unwrap_or_else(|| {
            crate::parts::requested_keys()
                .is_game_rule(slot, horizon_mod_runtime::registry_keys::GameRuleKind::Bool)
        });
        known.then_some(Self(slot)).ok_or("unknown bool rule slot")
    }
}

impl crate::IntGameRuleKey {
    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn from_slot(slot: u32) -> Result<Self, &'static str> {
        let known = crate::parts::registration_membership(
            crate::parts::RegistrationKeyKind::GameRule(
                horizon_mod_runtime::registry_keys::GameRuleKind::Int,
            ),
            slot,
        )
        .unwrap_or_else(|| {
            crate::parts::requested_keys()
                .is_game_rule(slot, horizon_mod_runtime::registry_keys::GameRuleKind::Int)
        });
        known.then_some(Self(slot)).ok_or("unknown int rule slot")
    }
}

fn resolved_game_events() -> Lookup<std::sync::OnceLock<Names>> {
    static EMPTY: std::sync::OnceLock<Names> = std::sync::OnceLock::new();
    installed_field(&EMPTY, |installed| &installed.resolved_game_events)
}

/// Complete startup game events in builtin registration order.
pub fn resolve_game_events<'a>(ids: impl IntoIterator<Item = &'a str>) -> Result<(), Vec<String>> {
    let table = resolved_game_events();
    let names = crate::parts::requested_keys()
        .game_events
        .complete(ids, |mod_id, id| {
            format!("mod {mod_id} requested unknown game event {id}")
        })?;
    publish_once(table, names, |id| already_resolved("game event", id))
}
/// Resolve an exact id in the installed load.
pub fn game_event_key(id: &str) -> Option<crate::GameEventKey> {
    let events = resolved_game_events();
    let names = events.get()?;
    Some(crate::GameEventKey(*names.slots.get(id)?))
}
/// Read an installed slot without trusting a retained mod key.
pub fn game_event_key_id(key: crate::GameEventKey) -> Option<String> {
    crate::parts::registration_name(crate::parts::RegistrationKeyKind::GameEvent, key.0)
        .or_else(|| resolved_game_events().get()?.id(key.0).map(str::to_owned))
}
impl crate::GameEventKey {
    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn from_slot(slot: u32) -> Result<Self, &'static str> {
        crate::parts::registration_membership(crate::parts::RegistrationKeyKind::GameEvent, slot)
            .unwrap_or_else(|| {
                resolved_game_events()
                    .get()
                    .is_some_and(|names| names.id(slot).is_some())
            })
            .then_some(Self(slot))
            .ok_or("unknown GameEventKey slot")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    fn menu_ids() -> Vec<String> {
        menu_keys()
            .into_iter()
            .map(|key| menu_key_id(key).expect("resolved menu key must have an id"))
            .collect()
    }

    fn menu_slot(id: &crate::Identifier) -> Option<u32> {
        resolved_menus()
            .read()
            .ok()?
            .as_ref()?
            .identifiers
            .get(id)
            .copied()
    }

    #[test]
    fn game_rule_slot_decodes_only_as_its_declared_kind() {
        use horizon_mod_runtime::registry_keys::{GameRuleKind, Requests};
        let mut requests = Requests::default();
        let bool_slot = requests
            .request_game_rule("example", "example:active", GameRuleKind::Bool)
            .unwrap();
        let int_slot = requests
            .request_game_rule("example", "example:cap", GameRuleKind::Int)
            .unwrap();
        let previous = crate::parts::REGISTERING_KEYS
            .with(|keys| keys.replace(Some(std::rc::Rc::new(std::cell::RefCell::new(requests)))));
        let decoded_bool =
            crate::wire::Reader::decode::<crate::BoolGameRuleKey>(&bool_slot.to_le_bytes());
        let cross_bool =
            crate::wire::Reader::decode::<crate::BoolGameRuleKey>(&int_slot.to_le_bytes());
        let decoded_int =
            crate::wire::Reader::decode::<crate::IntGameRuleKey>(&int_slot.to_le_bytes());
        let cross_int =
            crate::wire::Reader::decode::<crate::IntGameRuleKey>(&bool_slot.to_le_bytes());
        crate::parts::REGISTERING_KEYS.with(|keys| keys.replace(previous));
        assert_eq!(decoded_bool.unwrap().0, bool_slot);
        assert!(matches!(
            cross_bool,
            Err(crate::wire::WireError::Invalid("unknown bool rule slot"))
        ));
        assert_eq!(decoded_int.unwrap().0, int_slot);
        assert!(matches!(
            cross_int,
            Err(crate::wire::WireError::Invalid("unknown int rule slot"))
        ));
    }

    #[test]
    fn menu_registry_is_isolated_between_parts_installations() {
        crate::testing::with_parts_scope(|| {
            crate::parts::install_input(
                crate::__private::parts_installation::InstalledInput::default(),
            );
            assert!(menu_keys().is_empty());

            resolve_menus(["fixture:alpha", "fixture:beta"]).unwrap();
            assert_eq!(menu_ids(), ["fixture:alpha", "fixture:beta"]);
            let alpha_id = crate::Identifier::parse("fixture:alpha").unwrap();
            let beta_id = crate::Identifier::parse("fixture:beta").unwrap();
            let gamma_id = crate::Identifier::parse("fixture:gamma").unwrap();
            assert!(menu_slot(&alpha_id).is_some());
            assert!(menu_slot(&gamma_id).is_none());

            // A nested installation starts with a clean menu table and cannot leak into or
            // reorder the outer installation.
            crate::testing::with_parts_scope(|| {
                crate::parts::install_input(
                    crate::__private::parts_installation::InstalledInput::default(),
                );
                assert!(menu_keys().is_empty());
                assert!(menu_slot(&alpha_id).is_none());
                assert!(MenuKey::from_slot(0).is_err());

                resolve_menus(["fixture:gamma"]).unwrap();
                assert_eq!(menu_ids(), ["fixture:gamma"]);
                assert!(menu_slot(&gamma_id).is_some());
                assert!(menu_slot(&beta_id).is_none());
                assert!(MenuKey::from_slot(0).is_ok());
                assert!(MenuKey::from_slot(1).is_err());
            });

            // Outer installation retains its original order and keys unchanged.
            assert_eq!(menu_ids(), ["fixture:alpha", "fixture:beta"]);
            assert!(menu_slot(&alpha_id).is_some());
            assert!(menu_slot(&beta_id).is_some());
            assert!(menu_slot(&gamma_id).is_none());
        });
    }

    #[test]
    fn parallel_parts_installations_do_not_reorder_each_others_menus() {
        let barrier = Arc::new(Barrier::new(2));
        let b1 = Arc::clone(&barrier);
        let b2 = Arc::clone(&barrier);

        let t1 = std::thread::spawn(move || {
            crate::testing::with_parts_scope(|| {
                crate::parts::install_input(
                    crate::__private::parts_installation::InstalledInput::default(),
                );
                resolve_menus(["fixture:first", "fixture:second"]).unwrap();
                b1.wait();
                assert_eq!(menu_ids(), ["fixture:first", "fixture:second"]);
                b1.wait();
            });
        });

        let t2 = std::thread::spawn(move || {
            crate::testing::with_parts_scope(|| {
                crate::parts::install_input(
                    crate::__private::parts_installation::InstalledInput::default(),
                );
                resolve_menus(["fixture:second", "fixture:first"]).unwrap();
                b2.wait();
                assert_eq!(menu_ids(), ["fixture:second", "fixture:first"]);
                b2.wait();
            });
        });

        t1.join().unwrap();
        t2.join().unwrap();
    }
    fn fresh_parts<R>(f: impl FnOnce() -> R) -> R {
        crate::testing::with_parts_scope(|| {
            crate::parts::install_input(
                crate::__private::parts_installation::InstalledInput::default(),
            );
            f()
        })
    }

    #[test]
    fn item_registry_second_resolution_keeps_first_and_names_new_ids() {
        fresh_parts(|| {
            resolve_items(["fixture:alpha", "fixture:beta"]).unwrap();
            let alpha = item_key("fixture:alpha").unwrap();
            let beta = item_key("fixture:beta").unwrap();
            resolve_items(["fixture:beta", "fixture:alpha"]).unwrap();
            assert_eq!(item_keys(), [alpha, beta]);
            let errors =
                resolve_items(["fixture:alpha", "fixture:beta", "fixture:gamma"]).unwrap_err();
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].id, "fixture:gamma");
            assert!(item_key("fixture:gamma").is_none());
            assert_eq!(item_keys(), [alpha, beta]);
        });
    }

    #[test]
    fn item_registry_shorter_second_resolution_keeps_requested_item_key() {
        crate::testing::with_parts_scope(|| {
            let mut requests = horizon_mod_runtime::registry_keys::Requests::default();
            requests.items.request("fixture", "fixture:beta").unwrap();
            crate::parts::install_input(crate::__private::parts_installation::InstalledInput {
                registry_keys: requests,
                ..Default::default()
            });
            resolve_items(["fixture:alpha", "fixture:beta"]).unwrap();
            let alpha = item_key("fixture:alpha").unwrap();
            let beta = item_key("fixture:beta").unwrap();
            // The shorter covered list omits the mod-requested item and is
            // still accepted, keeping its original key.
            resolve_items(["fixture:alpha"]).unwrap();
            assert_eq!(item_key("fixture:beta"), Some(beta));
            assert_eq!(item_keys(), [alpha, beta]);
        });
    }

    #[test]
    fn block_registry_second_resolution_keeps_first_and_names_new_ids() {
        fresh_parts(|| {
            let definition = |_: &str| {
                horizon_mod_runtime::block_definitions::BlockDefinition::new(
                    &[&std::collections::BTreeMap::new()],
                    0,
                )
                .map_err(|error| format!("{error:?}"))
            };
            resolve_block_keys(["fixture:alpha", "fixture:beta"], definition).unwrap();
            let alpha = block_key("fixture:alpha").unwrap();
            let beta = block_key("fixture:beta").unwrap();
            // A covered second list never prepares definitions again.
            resolve_block_keys(["fixture:beta", "fixture:alpha"], |_| {
                Err("must not prepare".to_owned())
            })
            .unwrap();
            assert_eq!(block_keys(), [alpha, beta]);
            let errors =
                resolve_block_keys(["fixture:alpha", "fixture:beta", "fixture:gamma"], |_| {
                    Err("must not prepare".to_owned())
                })
                .unwrap_err();
            assert_eq!(
                errors,
                ["block registry already resolved without fixture:gamma"]
            );
            assert!(block_key("fixture:gamma").is_none());
            assert_eq!(block_keys(), [alpha, beta]);
        });
    }

    #[test]
    fn entity_type_registry_second_resolution_keeps_first_and_names_new_ids() {
        fresh_parts(|| {
            resolve_entity_types(["fixture:alpha", "fixture:beta"]).unwrap();
            let keys = entity_type_keys();
            resolve_entity_types(["fixture:beta", "fixture:alpha"]).unwrap();
            assert_eq!(entity_type_keys(), keys);
            // A shorter second list keeps every key.
            resolve_entity_types(["fixture:alpha"]).unwrap();
            assert_eq!(entity_type_keys(), keys);
            let errors = resolve_entity_types(["fixture:alpha", "fixture:beta", "fixture:gamma"])
                .unwrap_err();
            assert_eq!(
                errors,
                ["entity type registry already resolved without fixture:gamma"]
            );
            assert!(resolved_entity_type_key("fixture:gamma").is_none());
            assert_eq!(entity_type_keys(), keys);
        });
    }

    #[test]
    fn fluid_registry_second_resolution_keeps_first_and_names_new_ids() {
        fresh_parts(|| {
            resolve_fluids(&["fixture:alpha", "fixture:beta"], &["fixture:alpha"]).unwrap();
            let alpha = fluid_key("fixture:alpha").unwrap();
            let beta = fluid_key("fixture:beta").unwrap();
            resolve_fluids(&["fixture:beta", "fixture:alpha"], &["fixture:alpha"]).unwrap();
            assert_eq!(fluid_key("fixture:alpha"), Some(alpha));
            assert_eq!(world_fluid_key(0), Some(alpha));
            let errors = resolve_fluids(
                &["fixture:alpha", "fixture:beta", "fixture:gamma"],
                &["fixture:alpha"],
            )
            .unwrap_err();
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].id, "fixture:gamma");
            assert!(fluid_key("fixture:gamma").is_none());
            // A world-fluid mapping the first table would drop is named too.
            let errors =
                resolve_fluids(&["fixture:alpha", "fixture:beta"], &["fixture:beta"]).unwrap_err();
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].id, "fixture:beta");
            assert_eq!(fluid_key("fixture:beta"), Some(beta));
            assert_eq!(world_fluid_key(0), Some(alpha));
        });
    }

    #[test]
    fn block_entity_type_registry_second_resolution_keeps_first_and_names_new_ids() {
        fresh_parts(|| {
            resolve_block_entity_types(["fixture:alpha", "fixture:beta"], |_| Some(())).unwrap();
            let alpha = block_entity_type_key("fixture:alpha").unwrap();
            let beta = block_entity_type_key("fixture:beta").unwrap();
            resolve_block_entity_types(["fixture:beta", "fixture:alpha"], |_| Some(())).unwrap();
            assert_eq!(block_entity_type_key("fixture:alpha"), Some(alpha));
            let errors = resolve_block_entity_types(
                ["fixture:alpha", "fixture:beta", "fixture:gamma"],
                |_| Some(()),
            )
            .unwrap_err();
            assert_eq!(
                errors,
                ["block entity type registry already resolved without fixture:gamma"]
            );
            assert!(block_entity_type_key("fixture:gamma").is_none());
            assert_eq!(block_entity_type_key("fixture:beta"), Some(beta));
        });
    }

    #[test]
    fn effect_registry_second_resolution_keeps_first_and_names_new_and_moved_ids() {
        fresh_parts(|| {
            let index = |id: &str| match id {
                "fixture:alpha" => Some(0),
                "fixture:beta" => Some(1),
                "fixture:gamma" => Some(2),
                _ => None,
            };
            resolve_effects(["fixture:alpha", "fixture:beta"], index).unwrap();
            let alpha = effect_key("fixture:alpha").unwrap();
            let beta = effect_key("fixture:beta").unwrap();
            resolve_effects(["fixture:beta", "fixture:alpha"], index).unwrap();
            assert_eq!(effect_key("fixture:alpha"), Some(alpha));
            assert_eq!(effect_index(alpha), Some(0));
            assert_eq!(effect_id(alpha), Some("fixture:alpha"));
            assert_eq!(effect_id(EffectKey(u32::MAX)), None);
            let errors = resolve_effects(["fixture:alpha", "fixture:beta", "fixture:gamma"], index)
                .unwrap_err();
            assert_eq!(
                errors,
                ["effect registry already resolved without fixture:gamma"]
            );
            assert!(effect_key("fixture:gamma").is_none());
            // An engine index that moved between resolutions is refused.
            let errors = resolve_effects(["fixture:alpha", "fixture:beta"], |id| match id {
                "fixture:alpha" => Some(1),
                "fixture:beta" => Some(0),
                _ => None,
            })
            .unwrap_err();
            assert!(
                errors
                    .iter()
                    .any(|error| error.contains("fixture:alpha") && error.contains("index 0")),
                "{errors:?}"
            );
            assert_eq!(effect_index(alpha), Some(0));
            assert_eq!(effect_index(beta), Some(1));
        });
    }

    #[test]
    fn game_event_registry_second_resolution_keeps_first_and_names_new_ids() {
        fresh_parts(|| {
            resolve_game_events(["fixture:alpha", "fixture:beta"]).unwrap();
            let alpha = game_event_key("fixture:alpha").unwrap();
            let beta = game_event_key("fixture:beta").unwrap();
            resolve_game_events(["fixture:beta", "fixture:alpha"]).unwrap();
            assert_eq!(game_event_key("fixture:alpha"), Some(alpha));
            let errors = resolve_game_events(["fixture:alpha", "fixture:beta", "fixture:gamma"])
                .unwrap_err();
            assert_eq!(
                errors,
                ["game event registry already resolved without fixture:gamma"]
            );
            assert!(game_event_key("fixture:gamma").is_none());
            assert_eq!(game_event_key("fixture:beta"), Some(beta));
        });
    }

    #[test]
    fn menu_registry_second_resolution_keeps_or_extends_the_first() {
        fresh_parts(|| {
            resolve_menus(["fixture:alpha", "fixture:beta"]).unwrap();
            let keys = menu_keys();
            assert_eq!(menu_ids(), ["fixture:alpha", "fixture:beta"]);
            resolve_menus(["fixture:beta", "fixture:alpha"]).unwrap();
            assert_eq!(menu_keys(), keys);
            // A shorter second list keeps every key.
            resolve_menus(["fixture:alpha"]).unwrap();
            assert_eq!(menu_keys(), keys);
            // An invalid id refuses the whole list.
            resolve_menus(["fixture:gamma", "Not Valid!"]).unwrap_err();
            assert_eq!(menu_keys(), keys);
            let gamma = crate::Identifier::parse("fixture:gamma").unwrap();
            assert!(menu_slot(&gamma).is_none());
            // New ids extend the table; the first keys stay.
            resolve_menus(["fixture:alpha", "fixture:beta", "fixture:gamma"]).unwrap();
            assert_eq!(menu_keys()[..2], keys);
            assert_eq!(
                menu_ids(),
                ["fixture:alpha", "fixture:beta", "fixture:gamma"]
            );
        });
    }

    #[test]
    fn enchantment_reload_is_atomic_and_removed_keys_keep_identity() {
        resolve_enchantments(["fixture:ench_alpha", "fixture:ench_beta"]).unwrap();
        let before = enchantment_keys();
        let alpha = *before
            .iter()
            .find(|key| enchantment_key_id(**key).as_deref() == Some("fixture:ench_alpha"))
            .unwrap();
        // An invalid id in the middle refuses the whole list: none of its new
        // ids gains a live slot and the listed order is unchanged.
        let errors =
            resolve_enchantments(["fixture:ench_gamma", "Not Valid!", "fixture:ench_delta"])
                .unwrap_err();
        assert_eq!(errors.len(), 1);
        assert_eq!(enchantment_keys(), before);
        {
            let table = ENCHANTMENTS
                .read()
                .unwrap_or_else(|error| error.into_inner());
            let names = table.as_ref().expect("enchantments are resolved");
            assert!(!names.slots.contains_key("fixture:ench_gamma"));
            let gamma = crate::Identifier::parse("fixture:ench_gamma").unwrap();
            assert!(!names.identifiers.contains_key(&gamma));
        }
        for key in enchantment_keys() {
            let id = enchantment_key_id(key).unwrap();
            assert_ne!(id, "fixture:ench_gamma");
            assert_ne!(id, "fixture:ench_delta");
        }
        // A reload that removes an enchantment unlists it, and its retained
        // key still names it.
        resolve_enchantments(["fixture:ench_beta"]).unwrap();
        let listed: Vec<_> = enchantment_keys()
            .into_iter()
            .map(|key| enchantment_key_id(key).unwrap())
            .collect();
        assert_eq!(listed, ["fixture:ench_beta"]);
        assert_eq!(
            enchantment_key_id(alpha).as_deref(),
            Some("fixture:ench_alpha")
        );
        assert_eq!(EnchantmentKey::from_slot(alpha.0), Ok(alpha));
    }
}
