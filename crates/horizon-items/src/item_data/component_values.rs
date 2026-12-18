//! Shared persistent component parsing and borrowed decoded-value comparisons.
use crate::properties::resolvable;
use horizon_client_core::registries::Registries;
use horizon_core::nbt::{Compound, JavaString, Tag};

/// `DataComponents.MAX_STACK_SIZE`: decode the NbtOps number through `Codec.INT`.
pub fn max_stack_size(value: &Tag) -> Result<i32, String> {
    let size = crate::properties::component_int(value).ok_or("Not a number")?;
    if !(1..=99).contains(&size) {
        return Err(format!("Value must be within range [1;99]: {size}"));
    }
    Ok(size)
}

/// Component type names native mods register (`component_types`). The live
/// decoder's item registry is built from exported JSON and never sees them.
static NATIVE_COMPONENT_TYPES: std::sync::RwLock<Vec<String>> = std::sync::RwLock::new(Vec::new());

/// Record the native-mod component names so the live decoder accepts them too.
pub fn register_native_component_types<'a>(names: impl IntoIterator<Item = &'a str>) {
    let mut known = NATIVE_COMPONENT_TYPES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for name in names {
        if !known.iter().any(|entry| entry == name) {
            known.push(name.to_owned());
        }
    }
}

/// Check the persistent `DataComponentPatch.CODEC` used by inline modifiers.
pub fn validate_modifier_patch(patch: &Compound, reg: &Registries) -> Result<(), String> {
    decode_patch(patch, true, reg).map(drop)
}

/// Normalize a live component patch, including patches inside stack templates.
pub(super) fn decode_live_patch(patch: &Compound, reg: &Registries) -> Result<Compound, String> {
    decode_patch(patch, false, reg)
}

/// The registered types with no persistent codec (`DataComponentType` built
/// with `networkSynchronized` only): `DataComponentPatch.PatchKey` refuses
/// them in a persistent patch, set or removed.
const TRANSIENT_COMPONENTS: [&str; 3] = [
    "minecraft:additional_trade_cost",
    "minecraft:creative_slot_lock",
    "minecraft:map_post_processing",
];

fn not_a_map(value: &Tag) -> String {
    format!("Not a map: {}", horizon_client_core::snbt::to_snbt(value))
}

fn not_a_list(value: &Tag) -> String {
    format!("Not a list: {}", horizon_client_core::snbt::to_snbt(value))
}

fn no_key(key: &str, value: &Tag) -> String {
    format!(
        "No key {key} in MapLike[{}]",
        horizon_client_core::snbt::to_snbt(value)
    )
}

fn either(first: String, second: String) -> String {
    format!("Failed to parse either. First: {first}; Second: {second}")
}

/// `Item.CODEC` (`BuiltInRegistries.ITEM.holderByNameCodec`): a valid item
/// identifier naming a registered item. An unpopulated registry (standalone
/// catalogs) cannot refuse an id, as elsewhere.
fn item_error(value: &Tag, reg: &Registries) -> Option<String> {
    let Some(id) = resolvable::identifier(value) else {
        return Some(match value {
            Tag::String(raw) => format!("Not a valid resource location: {}", raw.to_string_lossy()),
            _ => "Not a string".into(),
        });
    };
    let known = reg.ids("minecraft:item");
    if !known.is_empty() && !known.iter().any(|known| id.matches_str(known)) {
        let Tag::String(id) = id.to_tag() else {
            unreachable!("encoded identifier")
        };
        return Some(format!(
            "Unknown registry key in ResourceKey[minecraft:root / minecraft:item]: {}",
            id.to_string_lossy()
        ));
    }
    None
}

fn decode_patch(patch: &Compound, persistent: bool, reg: &Registries) -> Result<Compound, String> {
    use horizon_world::datafix::dynamic::namespaced;

    let decode_item = |item: &Tag| decode_item_template(item, persistent, reg);
    patch
        .iter()
        .map(|(key, value)| {
            let text = key.to_string_lossy();
            let removed = text.strip_prefix('!');
            let raw_id = removed.unwrap_or(&text);
            let id = namespaced(raw_id);
            // `DataComponentPatch.PatchKey.CODEC`: the key must name a
            // registered type (`Identifier.tryParse` failing reads as 'null'),
            // and a persistent patch must not name a transient one. The
            // dispatched map reports a failed key twice. The runtime
            // registry also holds the types mods register through the
            // `component_types` hook, which the static vanilla table lacks.
            let registered = horizon_client_core::DATA_COMPONENT_TYPES.contains(&id.as_str())
                || reg
                    .ids("minecraft:data_component_type")
                    .iter()
                    .any(|known| known == &id)
                || reg.persistent_components.iter().any(|known| known == &id)
                || NATIVE_COMPONENT_TYPES
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .any(|known| known == &id);
            let key_error = if !registered {
                let shown = match horizon_world::datafix::identifier(raw_id) {
                    Some((ns, path)) => format!("{ns}:{path}"),
                    None => "null".to_owned(),
                };
                let error = format!("No component with type: '{shown}'");
                Some(format!("{error}; {error}"))
            } else if persistent && TRANSIENT_COMPONENTS.contains(&id.as_str()) {
                let error = format!("'{id}' is not a persistent component");
                Some(format!("{error}; {error}"))
            } else {
                None
            };
            let decoded = if let Some(error) = key_error {
                Err(error)
            } else {
                match id.as_str() {
                    _ if removed.is_some() => {
                        // `Removed.CODEC` is a unit map codec: the removed
                        // entry's value must still be a map; its contents are
                        // ignored.
                        if matches!(value, Tag::Compound(_)) {
                            Ok(value.clone())
                        } else {
                            Err(not_a_map(value))
                        }
                    }
                    "minecraft:max_stack_size" => max_stack_size(value).map(Tag::Int),
                    "minecraft:container" => map_items(value, Some(256), |slot| {
                        // `ItemContainerContents.Slot.CODEC` is a record codec:
                        // `slot` (an int in [0;255]) and `item` are required.
                        if !matches!(slot, Tag::Compound(_)) {
                            return Err(not_a_map(slot));
                        }
                        let slot_number = crate::properties::component_int(
                            slot.get("slot").ok_or_else(|| no_key("slot", slot))?,
                        )
                        .ok_or("Not a number")?;
                        if !(0..=255).contains(&slot_number) {
                            return Err(format!(
                                "Value must be within range [0;255]: {slot_number}"
                            ));
                        }
                        slot.get("item").ok_or_else(|| no_key("item", slot))?;
                        map_fields(slot, |key, field| {
                            if key == &JavaString::from("item") {
                                decode_item(field)
                            } else {
                                Ok(field.clone())
                            }
                        })
                    }),
                    // `BundleContents.CODEC` is unbounded; `ChargedProjectiles.CODEC`
                    // is a `sizeLimitedListOf(1024)`.
                    "minecraft:bundle_contents" => map_items(value, None, decode_item),
                    "minecraft:charged_projectiles" => map_items(value, Some(1024), decode_item),
                    "minecraft:use_remainder" => decode_item(value),
                    "minecraft:pot_decorations" => {
                        // `PotDecorations.CODEC` is a record codec over the four sides.
                        if !matches!(value, Tag::Compound(_)) {
                            Err(not_a_map(value))
                        } else {
                            map_fields(value, |key, field| match key.to_string_lossy().as_str() {
                                "back" | "left" | "right" | "front" => decode_item(field),
                                _ => Ok(field.clone()),
                            })
                        }
                    }
                    _ => Ok(value.clone()),
                }
            };
            decoded
                .map(|value| {
                    let id = if removed.is_some() {
                        format!("!{id}")
                    } else {
                        id
                    };
                    (id.as_str().into(), value)
                })
                .map_err(|error| {
                    let missed = Tag::compound([(key.clone(), value.clone())]);
                    format!(
                        "{error} missed input: {}",
                        horizon_client_core::snbt::to_snbt(&missed)
                    )
                })
        })
        .collect()
}

fn decode_item_template(value: &Tag, persistent: bool, reg: &Registries) -> Result<Tag, String> {
    // `ItemStackTemplate.CODEC` is the record codec with the item-id string
    // codec as its alternative; anything else fails both.
    match value {
        Tag::Compound(_) => {}
        Tag::String(_) => {
            return item_error(value, reg).map_or_else(
                || Ok(value.clone()),
                |second| Err(either(not_a_map(value), second)),
            );
        }
        other => {
            return Err(format!(
                "Failed to parse either. First: {}; Second: Not a string",
                not_a_map(other)
            ));
        }
    }
    // The record's fields report last declared first (`components`, then
    // `count`, then `id`). Only a `count`/`components` failure keeps the
    // record's partial value on its own; without a valid `id` the string
    // alternative's failure joins the record's.
    let components = match value.get("components") {
        Some(Tag::Compound(patch)) => {
            decode_patch(patch, persistent, reg).map(|compound| Some(Tag::Compound(compound)))
        }
        Some(other) => Err(not_a_map(other)),
        None => Ok(None),
    };
    let count_error = match value.get("count") {
        Some(count) => match crate::properties::component_int(count) {
            Some(n) if (1..=99).contains(&n) => None,
            Some(n) => Some(format!("Value must be within range [1;99]: {n}")),
            None => Some("Not a number".into()),
        },
        None => None,
    };
    let id_error = match value.get("id") {
        Some(id) => item_error(id, reg),
        None => Some(no_key("id", value)),
    };
    let mut first: Vec<String> = Vec::new();
    if let Err(error) = &components {
        first.push(error.clone());
    }
    if let Some(error) = &count_error {
        first.push(error.clone());
    }
    if let Some(error) = &id_error {
        first.push(error.clone());
    }
    if !first.is_empty() {
        return if id_error.is_none() {
            Err(first.join("; "))
        } else {
            Err(either(first.join("; "), "Not a string".into()))
        };
    }
    map_fields(value, |key, field| {
        if key == &JavaString::from("components") {
            // Validated above; the decoded patch replaces the raw one.
            match &components {
                Ok(tag) => Ok(tag.clone().unwrap_or_else(|| field.clone())),
                Err(_) => Ok(field.clone()),
            }
        } else {
            Ok(field.clone())
        }
    })
}

fn map_items(
    value: &Tag,
    limit: Option<usize>,
    decode: impl FnMut(&Tag) -> Result<Tag, String>,
) -> Result<Tag, String> {
    // NbtOps exposes every CollectionTag as a list, including primitive
    // arrays; an empty one reads as an empty list. Non-empty primitive
    // arrays hold numbers, not items, and stay rejected.
    let items: &[Tag] = match value {
        Tag::List(items) => items.as_slice(),
        Tag::ByteArray(items) if items.is_empty() => &[],
        Tag::IntArray(items) if items.is_empty() => &[],
        Tag::LongArray(items) if items.is_empty() => &[],
        _ => return Err(not_a_list(value)),
    };
    if let Some(max) = limit.filter(|max| items.len() > *max) {
        // `Codec.sizeLimitedListOf`.
        return Err(format!("List too big: {} > {max}", items.len()));
    }
    items
        .iter()
        .map(decode)
        .collect::<Result<_, _>>()
        .map(Tag::List)
}

fn map_fields(
    value: &Tag,
    decode: impl Fn(&JavaString, &Tag) -> Result<Tag, String>,
) -> Result<Tag, String> {
    let Tag::Compound(fields) = value else {
        return Ok(value.clone());
    };
    fields
        .iter()
        .map(|(key, field)| decode(key, field).map(|field| (key.clone(), field)))
        .collect::<Result<_, _>>()
        .map(Tag::Compound)
}

/// Decode `Identifier.CODEC` without requiring a registered resource.
pub fn identifier(value: &Tag) -> Result<Tag, String> {
    if !matches!(value, Tag::String(_)) {
        return Err("Not a string".into());
    }
    resolvable::identifier(value)
        .map(resolvable::Identifier::to_tag)
        .ok_or_else(|| "Not a valid resource location".into())
}

pub(crate) fn identifier_equal(a: Option<&Tag>, b: Option<&Tag>) -> bool {
    match (
        a.and_then(resolvable::identifier),
        b.and_then(resolvable::identifier),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// `HolderSetCodec`: a named tag or an ordered direct list of registry references.
/// A single reference is the compact spelling of a one-element direct list.
enum HolderSet<'a> {
    Named(resolvable::Identifier<'a>),
    Direct(&'a [Tag]),
}

fn holders(value: &Tag) -> Option<HolderSet<'_>> {
    match value {
        Tag::String(name) if name.0.first() == Some(&u16::from(b'#')) => {
            resolvable::identifier_units(&name.0[1..]).map(HolderSet::Named)
        }
        value @ Tag::String(_) => Some(HolderSet::Direct(std::slice::from_ref(value))),
        Tag::List(values) => Some(HolderSet::Direct(values)),
        // NbtOps exposes every CollectionTag as a list, including primitive arrays.
        Tag::ByteArray(values) if values.is_empty() => Some(HolderSet::Direct(&[])),
        Tag::IntArray(values) if values.is_empty() => Some(HolderSet::Direct(&[])),
        Tag::LongArray(values) if values.is_empty() => Some(HolderSet::Direct(&[])),
        _ => None,
    }
}

fn registered(value: &Tag, names: &[String]) -> bool {
    let Tag::String(value) = value else {
        return false;
    };
    names
        .iter()
        .any(|name| name.encode_utf16().eq(value.0.iter().copied()))
}

/// `HolderSetCodec` with `RegistryFixedCodec` and compact singleton spelling.
/// Registry access includes the load's pack/mod entries; inline values are refused.
pub fn holder_set(value: &Tag, registry_key: &str, registry: &Registries) -> Result<Tag, String> {
    match holders(value).ok_or("Expected a registry reference, list of references, or #tag")? {
        HolderSet::Named(name) => {
            let name = name.to_tag();
            if !registered(&name, registry.tags(registry_key)) {
                let Tag::String(name) = name else {
                    unreachable!("encoded identifier")
                };
                return Err(format!(
                    "Missing tag: '{}' in '{registry_key}'",
                    name.to_string_lossy()
                ));
            }
            let Tag::String(mut name) = name else {
                unreachable!("encoded identifier")
            };
            name.0.insert(0, u16::from(b'#'));
            Ok(Tag::String(name))
        }
        HolderSet::Direct(values) => Ok(Tag::List(
            values
                .iter()
                .map(|value| {
                    let value = identifier(value)?;
                    if !registered(&value, registry.ids(registry_key)) {
                        let Tag::String(name) = value else {
                            unreachable!("encoded identifier")
                        };
                        return Err(format!(
                            "Failed to get element {} from registry {registry_key}",
                            name.to_string_lossy()
                        ));
                    }
                    Ok(value)
                })
                .collect::<Result<_, String>>()?,
        )),
    }
}

/// Named sets compare by registry tag identity; direct lists preserve order/duplicates.
pub fn holder_set_equal(a: &Tag, b: &Tag) -> bool {
    match (holders(a), holders(b)) {
        (Some(HolderSet::Named(a)), Some(HolderSet::Named(b))) => a == b,
        (Some(HolderSet::Direct(a)), Some(HolderSet::Direct(b))) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(a, b)| identifier_equal(Some(a), Some(b)))
        }
        _ => false,
    }
}

/// `DamageResistant.CODEC` has one required field and ignores unknown record fields.
fn damage_types(value: &Tag) -> Option<&Tag> {
    let Tag::Compound(_) = value else {
        return None;
    };
    value.get("types")
}

/// Full persistent `DamageResistant.CODEC`, without inline damage definitions.
pub fn damage_resistant(value: &Tag, registry: &Registries) -> Result<Tag, String> {
    let types = holder_set(
        damage_types(value).ok_or("Missing field types in damage resistance map")?,
        "minecraft:damage_type",
        registry,
    )?;
    Ok(Tag::compound([("types", types)]))
}

pub(crate) fn damage_resistant_equal(a: Option<&Tag>, b: Option<&Tag>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    match (damage_types(a), damage_types(b)) {
        (Some(a), Some(b)) => holder_set_equal(a, b),
        _ => false,
    }
}
