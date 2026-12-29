//! Vanilla `ItemStack.OPTIONAL_CODEC` JSON encode and decode over `JsonOps`.
//!
//! Empty stacks (`None`) encode to and decode from `{}`. Non-empty stacks carry
//! `"id"`, `"count"` (`1..=99`, always written at the top level, omitted when
//! `1` inside nested `ItemStackTemplate`s), and optional `"components"` with
//! `"!id": {}` for explicit component removals.

use crate::items::{ItemStack, Items};
use horizon_core::nbt::{Compound, JavaString, Tag};
use horizon_core::provenance::StackId;
use serde_json::{Map, Number, Value};
use std::fmt;
use std::sync::Arc;

/// Maximum JSON byte length accepted by [`item_from_json`] / [`item_from_json_with`]:
/// matches binary NBT's 2 MiB quota (`NbtAccounter`).
pub const MAX_JSON_BYTES: usize = 2 * 1024 * 1024;

/// Maximum JSON nesting depth accepted by [`item_from_json`] / [`item_from_json_with`]:
/// matches binary NBT's 512-level depth limit.
pub const MAX_JSON_DEPTH: usize = 512;

/// Failure encoding or decoding an optional [`ItemStack`] as vanilla JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemJsonCodecError {
    /// Syntactically invalid JSON or input exceeding the codec's size/depth bound.
    InvalidJson { reason: String },
    /// A specific JSON field failed decoding or validation.
    InvalidField { field: String, reason: String },
    /// The JSON value or stack is invalid outside a single named field.
    InvalidValue { reason: String },
}

impl ItemJsonCodecError {
    /// The failing field path when the error points to a specific field.
    pub fn field(&self) -> Option<&str> {
        match self {
            Self::InvalidField { field, .. } => Some(field.as_str()),
            _ => None,
        }
    }

    fn invalid_field(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::InvalidField {
            field: field.into(),
            reason: reason.into(),
        }
    }
}

impl fmt::Display for ItemJsonCodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson { reason } => write!(f, "invalid JSON: {reason}"),
            Self::InvalidField { field, reason } => write!(f, "invalid field '{field}': {reason}"),
            Self::InvalidValue { reason } => write!(f, "invalid value: {reason}"),
        }
    }
}

impl std::error::Error for ItemJsonCodecError {}

/// Encode an optional [`ItemStack`] as vanilla `ItemStack.OPTIONAL_CODEC` JSON
/// without a loaded item table.
pub fn item_to_json(stack: Option<&ItemStack>) -> Result<String, ItemJsonCodecError> {
    item_to_json_with(stack, None)
}

/// Encode an optional [`ItemStack`] as vanilla `ItemStack.OPTIONAL_CODEC` JSON,
/// eliding prototype defaults when `items` is provided.
pub fn item_to_json_with(
    stack: Option<&ItemStack>,
    items: Option<&Items>,
) -> Result<String, ItemJsonCodecError> {
    let value = encode_optional_stack_value(stack, items)?;
    let json = serde_json::to_string(&value).map_err(|err| ItemJsonCodecError::InvalidValue {
        reason: err.to_string(),
    })?;
    check_size(&json)?;
    Ok(json)
}

fn check_size(json: &str) -> Result<(), ItemJsonCodecError> {
    if json.len() > MAX_JSON_BYTES {
        return Err(ItemJsonCodecError::InvalidJson {
            reason: format!("JSON exceeds maximum length of {MAX_JSON_BYTES} bytes"),
        });
    }
    Ok(())
}

/// Decode an optional [`ItemStack`] from vanilla `ItemStack.OPTIONAL_CODEC` JSON
/// without registry membership checks.
pub fn item_from_json(json: &str) -> Result<Option<ItemStack>, ItemJsonCodecError> {
    item_from_json_with(json, None, |_| true)
}

/// Decode an optional [`ItemStack`] from vanilla `ItemStack.OPTIONAL_CODEC` JSON,
/// validating item and component registrations against `items` and `component_allowed`.
pub fn item_from_json_with(
    json: &str,
    items: Option<&Items>,
    component_allowed: impl Fn(&str) -> bool,
) -> Result<Option<ItemStack>, ItemJsonCodecError> {
    check_size(json)?;
    let value: Value =
        serde_json::from_str(json).map_err(|err| ItemJsonCodecError::InvalidJson {
            reason: err.to_string(),
        })?;
    check_depth(&value, 0)?;
    let map = value
        .as_object()
        .ok_or_else(|| ItemJsonCodecError::InvalidValue {
            reason: "expected a JSON object".to_owned(),
        })?;
    if map.is_empty() {
        return Ok(None);
    }
    decode_stack_object(map, "", items, &component_allowed).map(Some)
}

fn check_depth(value: &Value, depth: usize) -> Result<(), ItemJsonCodecError> {
    if depth > MAX_JSON_DEPTH {
        return Err(ItemJsonCodecError::InvalidJson {
            reason: format!("JSON nesting exceeds maximum depth of {MAX_JSON_DEPTH}"),
        });
    }
    match value {
        Value::Array(items) => {
            for item in items {
                check_depth(item, depth + 1)?;
            }
        }
        Value::Object(map) => {
            for val in map.values() {
                check_depth(val, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Encoding (ItemStack -> serde_json::Value)
// ---------------------------------------------------------------------------

fn encode_optional_stack_value(
    stack: Option<&ItemStack>,
    items: Option<&Items>,
) -> Result<Value, ItemJsonCodecError> {
    let Some(stack) = stack else {
        return Ok(Value::Object(Map::new()));
    };
    if stack.count == 0 || &*stack.item == "minecraft:air" {
        return Ok(Value::Object(Map::new()));
    }
    encode_stack_value(stack, items, false)
}

fn encode_stack_value(
    stack: &ItemStack,
    items: Option<&Items>,
    omit_default_count: bool,
) -> Result<Value, ItemJsonCodecError> {
    let (namespace, path) = horizon_world::datafix::identifier(&stack.item).ok_or_else(|| {
        ItemJsonCodecError::invalid_field("id", format!("invalid item identifier '{}'", stack.item))
    })?;
    let id = format!("{namespace}:{path}");
    if id == "minecraft:air" {
        return Err(ItemJsonCodecError::invalid_field(
            "id",
            "item must not be minecraft:air",
        ));
    }
    if !(1..=99).contains(&stack.count) {
        return Err(ItemJsonCodecError::invalid_field(
            "count",
            format!("count {} must be within range [1;99]", stack.count),
        ));
    }
    if i32::try_from(stack.damage).is_err() {
        return Err(ItemJsonCodecError::invalid_field(
            "components.minecraft:damage",
            "damage exceeds the signed integer range",
        ));
    }
    let mut map = Map::new();
    map.insert("id".to_owned(), Value::String(id));
    if !omit_default_count || stack.count != 1 {
        map.insert("count".to_owned(), Value::Number(Number::from(stack.count)));
    }
    if let Some(mut components) = encode_stack_components_for_json(stack, items) {
        crate::item_nbt::canonical_saved_components(&mut components);
        if let Tag::Compound(patch) = components
            && !patch.is_empty()
        {
            let json_patch = encode_component_patch(&patch, items)?;
            if !json_patch.is_empty() {
                map.insert("components".to_owned(), Value::Object(json_patch));
            }
        }
    }
    Ok(Value::Object(map))
}

fn encode_stack_components_for_json(stack: &ItemStack, items: Option<&Items>) -> Option<Tag> {
    let mut components = match items {
        Some(items) => crate::item_data::encode_components_with_items(stack, items)?,
        None => crate::item_data::encode_components(stack)?,
    };
    if let Some(items) = items
        && let Some(prototype) = items.component_defaults.get(&*stack.item)
        && let Tag::Compound(patch) = &mut components
    {
        crate::item_data::prototype_patch_for_item(&stack.item, patch, prototype);
        if patch.is_empty() {
            return None;
        }
    }
    Some(components)
}

fn encode_component_patch(
    patch: &Compound,
    items: Option<&Items>,
) -> Result<Map<String, Value>, ItemJsonCodecError> {
    let mut out = Map::new();
    for (key, value) in patch {
        let raw_key = key.to_string_lossy();
        if let Some(removed) = raw_key.strip_prefix('!') {
            let id = horizon_world::datafix::dynamic::namespaced(removed);
            if id == "minecraft:map_post_processing" {
                continue;
            }
            out.insert(format!("!{id}"), Value::Object(Map::new()));
            continue;
        }
        let id = horizon_world::datafix::dynamic::namespaced(&raw_key);
        if id == "minecraft:map_post_processing" {
            continue;
        }
        let encoded = encode_component_value(&id, value, items).map_err(|error| {
            let path = format!("components.{id}");
            match error {
                ItemJsonCodecError::InvalidField { field, reason } => {
                    ItemJsonCodecError::invalid_field(field_path(&path, &field), reason)
                }
                ItemJsonCodecError::InvalidValue { reason } => {
                    ItemJsonCodecError::invalid_field(path, reason)
                }
                other => other,
            }
        })?;
        out.insert(id, encoded);
    }
    Ok(out)
}

fn encode_component_value(
    id: &str,
    tag: &Tag,
    items: Option<&Items>,
) -> Result<Value, ItemJsonCodecError> {
    match id {
        "minecraft:enchantment_glint_override" => match tag {
            Tag::Byte(b) => Ok(Value::Bool(*b != 0)),
            other => tag_to_json(other),
        },
        "minecraft:unbreakable"
        | "minecraft:glider"
        | "minecraft:intangible_projectile"
        | "minecraft:waxed"
        | "minecraft:creative_slot_lock" => Ok(Value::Object(Map::new())),
        "minecraft:custom_name" | "minecraft:item_name" => encode_text_component_tag(tag),
        "minecraft:lore" => match tag {
            Tag::List(lines) => lines
                .iter()
                .map(encode_text_component_tag)
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array),
            other => tag_to_json(other),
        },
        "minecraft:container" => encode_container_tag(tag, items),
        "minecraft:bundle_contents" | "minecraft:charged_projectiles" => match tag {
            Tag::List(entries) => entries
                .iter()
                .map(|entry| encode_nested_template_tag(entry, items))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array),
            other => tag_to_json(other),
        },
        "minecraft:use_remainder" => encode_nested_template_tag(tag, items),
        "minecraft:custom_model_data" => {
            let mut model = tag_to_json(tag)?;
            if let Some(Value::Array(flags)) = model.get_mut("flags") {
                for flag in flags {
                    if let Some(number) = flag.as_i64() {
                        *flag = Value::Bool(number != 0);
                    }
                }
            }
            Ok(model)
        }
        "minecraft:food" => encode_compound_with_bools(tag, &["can_always_eat"]),
        "minecraft:tooltip_display" => encode_compound_with_bools(tag, &["hide_tooltip"]),
        "minecraft:use_effects" => {
            encode_compound_with_bools(tag, &["can_sprint", "interact_vibrations"])
        }
        "minecraft:lodestone_tracker" => encode_compound_with_bools(tag, &["tracked"]),
        "minecraft:written_book_content" => encode_written_book_tag(tag),
        "minecraft:potion_contents" => encode_potion_contents_tag(tag),
        "minecraft:firework_explosion" => encode_explosion(tag),
        "minecraft:fireworks" => encode_fireworks_tag(tag),
        "minecraft:equippable" => encode_compound_with_bools(
            tag,
            &[
                "dispensable",
                "swappable",
                "damage_on_hurt",
                "equip_on_interact",
                "can_be_sheared",
            ],
        ),
        _ => tag_to_json(tag),
    }
}

fn encode_container_tag(tag: &Tag, items: Option<&Items>) -> Result<Value, ItemJsonCodecError> {
    let Tag::List(entries) = tag else {
        return tag_to_json(tag);
    };
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let Tag::Compound(fields) = entry else {
            out.push(tag_to_json(entry)?);
            continue;
        };
        let mut map = Map::new();
        for (k, v) in fields {
            let key = k.to_string_lossy();
            let val = if key == "item" {
                encode_nested_template_tag(v, items)?
            } else {
                tag_to_json(v)?
            };
            map.insert(key, val);
        }
        out.push(Value::Object(map));
    }
    Ok(Value::Array(out))
}

fn encode_nested_template_tag(
    tag: &Tag,
    items: Option<&Items>,
) -> Result<Value, ItemJsonCodecError> {
    let Tag::Compound(fields) = tag else {
        return tag_to_json(tag);
    };
    let mut map = Map::new();
    for (k, v) in fields {
        let key = k.to_string_lossy();
        match key.as_str() {
            "id" => {
                if let Tag::String(s) = v {
                    let id = horizon_world::datafix::dynamic::namespaced(&s.to_string_lossy());
                    map.insert("id".to_owned(), Value::String(id));
                } else {
                    map.insert("id".to_owned(), tag_to_json(v)?);
                }
            }
            "count" => {
                let count = match v {
                    Tag::Byte(n) => i64::from(*n),
                    Tag::Short(n) => i64::from(*n),
                    Tag::Int(n) => i64::from(*n),
                    Tag::Long(n) => *n,
                    _ => {
                        return Err(ItemJsonCodecError::invalid_field(
                            "count",
                            "expected integer",
                        ));
                    }
                };
                if !(1..=99).contains(&count) {
                    return Err(ItemJsonCodecError::invalid_field(
                        "count",
                        format!("count {count} must be within range [1;99]"),
                    ));
                }
                // ItemStackTemplate.CODEC uses optionalFieldOf("count", 1), omitting 1.
                if count != 1 {
                    map.insert("count".to_owned(), Value::Number(Number::from(count)));
                }
            }
            "components" => {
                if let Tag::Compound(patch) = v {
                    let encoded = encode_component_patch(patch, items)?;
                    if !encoded.is_empty() {
                        map.insert("components".to_owned(), Value::Object(encoded));
                    }
                } else {
                    map.insert("components".to_owned(), tag_to_json(v)?);
                }
            }
            _ => {
                map.insert(key, tag_to_json(v)?);
            }
        }
    }
    Ok(Value::Object(map))
}

fn encode_text_component_tag(tag: &Tag) -> Result<Value, ItemJsonCodecError> {
    match tag {
        Tag::String(s) => Ok(Value::String(s.to_string_lossy())),
        Tag::List(items) => items
            .iter()
            .map(encode_text_component_tag)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Tag::Compound(fields) => {
            let mut map = Map::new();
            for (k, v) in fields {
                let key = k.to_string_lossy();
                let val = match (key.as_str(), v) {
                    (
                        "bold" | "italic" | "underlined" | "strikethrough" | "obfuscated"
                        | "interpret",
                        Tag::Byte(b),
                    ) => Value::Bool(*b != 0),
                    ("extra" | "with", Tag::List(list)) => Value::Array(
                        list.iter()
                            .map(encode_text_component_tag)
                            .collect::<Result<Vec<_>, _>>()?,
                    ),
                    ("separator", other) => encode_text_component_tag(other)?,
                    _ => tag_to_json(v)?,
                };
                map.insert(key, val);
            }
            Ok(Value::Object(map))
        }
        other => tag_to_json(other),
    }
}

fn encode_written_book_tag(tag: &Tag) -> Result<Value, ItemJsonCodecError> {
    let Tag::Compound(fields) = tag else {
        return tag_to_json(tag);
    };
    let mut map = Map::new();
    for (k, v) in fields {
        let key = k.to_string_lossy();
        let val = match (key.as_str(), v) {
            ("resolved", Tag::Byte(b)) => Value::Bool(*b != 0),
            ("pages", Tag::List(pages)) => Value::Array(
                pages
                    .iter()
                    .map(encode_filterable_text_tag)
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            _ => tag_to_json(v)?,
        };
        map.insert(key, val);
    }
    Ok(Value::Object(map))
}

fn encode_filterable_text_tag(tag: &Tag) -> Result<Value, ItemJsonCodecError> {
    let Tag::Compound(fields) = tag else {
        return encode_text_component_tag(tag);
    };
    if fields.contains_key(&JavaString::from("raw")) {
        let mut map = Map::new();
        for (k, v) in fields {
            let key = k.to_string_lossy();
            let val = match key.as_str() {
                "raw" | "filtered" => encode_text_component_tag(v)?,
                _ => tag_to_json(v)?,
            };
            map.insert(key, val);
        }
        Ok(Value::Object(map))
    } else {
        encode_text_component_tag(tag)
    }
}

fn encode_potion_contents_tag(tag: &Tag) -> Result<Value, ItemJsonCodecError> {
    let Tag::Compound(fields) = tag else {
        return tag_to_json(tag);
    };
    let mut map = Map::new();
    for (k, v) in fields {
        let key = k.to_string_lossy();
        let val = match (key.as_str(), v) {
            ("custom_effects", Tag::List(effects)) => Value::Array(
                effects
                    .iter()
                    .map(|e| {
                        encode_compound_with_bools(e, &["ambient", "show_particles", "show_icon"])
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            _ => tag_to_json(v)?,
        };
        map.insert(key, val);
    }
    Ok(Value::Object(map))
}

fn encode_explosion(tag: &Tag) -> Result<Value, ItemJsonCodecError> {
    encode_compound_with_bools(tag, &["has_trail", "has_twinkle"])
}

fn encode_fireworks_tag(tag: &Tag) -> Result<Value, ItemJsonCodecError> {
    let Tag::Compound(fields) = tag else {
        return tag_to_json(tag);
    };
    let mut map = Map::new();
    for (k, v) in fields {
        let key = k.to_string_lossy();
        let val = match (key.as_str(), v) {
            ("explosions", Tag::List(explosions)) => Value::Array(
                explosions
                    .iter()
                    .map(encode_explosion)
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            _ => tag_to_json(v)?,
        };
        map.insert(key, val);
    }
    Ok(Value::Object(map))
}

fn encode_compound_with_bools(tag: &Tag, bool_keys: &[&str]) -> Result<Value, ItemJsonCodecError> {
    let Tag::Compound(fields) = tag else {
        return tag_to_json(tag);
    };
    let mut map = Map::new();
    for (k, v) in fields {
        let key = k.to_string_lossy();
        let val = if bool_keys.contains(&key.as_str())
            && let Tag::Byte(b) = v
        {
            Value::Bool(*b != 0)
        } else {
            tag_to_json(v)?
        };
        map.insert(key, val);
    }
    Ok(Value::Object(map))
}

fn tag_to_json(tag: &Tag) -> Result<Value, ItemJsonCodecError> {
    Ok(match tag {
        Tag::End => Value::Null,
        Tag::Byte(v) => Value::Number(Number::from(*v)),
        Tag::Short(v) => Value::Number(Number::from(*v)),
        Tag::Int(v) => Value::Number(Number::from(*v)),
        Tag::Long(v) => Value::Number(Number::from(*v)),
        Tag::Float(bits) => {
            let f = f32::from_bits(*bits);
            if !f.is_finite() {
                return Err(ItemJsonCodecError::InvalidValue {
                    reason: format!("non-finite float value {f}"),
                });
            }
            // Match Java Float.toString precision (e.g. 0.1f -> 0.1, 1.0f -> 1.0)
            // without exposing f32->f64 binary widening artifacts.
            let text = f.to_string();
            let widened: f64 = text.parse().unwrap_or(f64::from(f));
            let num =
                Number::from_f64(widened).ok_or_else(|| ItemJsonCodecError::InvalidValue {
                    reason: format!("non-finite float value {f}"),
                })?;
            Value::Number(num)
        }
        Tag::Double(bits) => {
            let d = f64::from_bits(*bits);
            let num = Number::from_f64(d).ok_or_else(|| ItemJsonCodecError::InvalidValue {
                reason: format!("non-finite double value {d}"),
            })?;
            Value::Number(num)
        }
        Tag::String(s) => Value::String(s.to_string_lossy()),
        Tag::ByteArray(arr) => {
            Value::Array(arr.iter().map(|v| Value::Number((*v).into())).collect())
        }
        Tag::IntArray(arr) => {
            Value::Array(arr.iter().map(|v| Value::Number((*v).into())).collect())
        }
        Tag::LongArray(arr) => {
            Value::Array(arr.iter().map(|v| Value::Number((*v).into())).collect())
        }
        Tag::List(list) => Value::Array(
            list.iter()
                .map(tag_to_json)
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Tag::Compound(fields) => {
            let mut map = Map::with_capacity(fields.len());
            for (k, v) in fields {
                map.insert(k.to_string_lossy(), tag_to_json(v)?);
            }
            Value::Object(map)
        }
    })
}

// ---------------------------------------------------------------------------
// Decoding (serde_json::Value -> ItemStack)
// ---------------------------------------------------------------------------

fn field_path(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}.{name}")
    }
}

fn decode_stack_object(
    map: &Map<String, Value>,
    prefix: &str,
    items: Option<&Items>,
    component_allowed: &impl Fn(&str) -> bool,
) -> Result<ItemStack, ItemJsonCodecError> {
    let id_field = field_path(prefix, "id");
    let raw_id = match map.get("id") {
        None | Some(Value::Null) => {
            return Err(ItemJsonCodecError::invalid_field(
                id_field,
                "missing required field",
            ));
        }
        Some(Value::String(s)) => s.as_str(),
        Some(_) => {
            return Err(ItemJsonCodecError::invalid_field(
                id_field,
                "expected a string",
            ));
        }
    };
    let (namespace, path) = horizon_world::datafix::identifier(raw_id).ok_or_else(|| {
        ItemJsonCodecError::invalid_field(&id_field, format!("invalid identifier '{raw_id}'"))
    })?;
    let id = format!("{namespace}:{path}");
    if id == "minecraft:air" {
        return Err(ItemJsonCodecError::invalid_field(
            &id_field,
            "item must not be minecraft:air",
        ));
    }
    if let Some(items) = items
        && items.get(&id).is_none()
    {
        return Err(ItemJsonCodecError::invalid_field(
            &id_field,
            format!("unknown item '{id}'"),
        ));
    }

    let count_field = field_path(prefix, "count");
    let count = match map.get("count") {
        None | Some(Value::Null) => 1u32,
        Some(value) => {
            let n = expect_int(value, &count_field)?;
            if !(1..=99).contains(&n) {
                return Err(ItemJsonCodecError::invalid_field(
                    &count_field,
                    format!("value must be within range [1;99]: {n}"),
                ));
            }
            n as u32
        }
    };

    let components_field = field_path(prefix, "components");
    let decoded_patch = match map.get("components") {
        None | Some(Value::Null) => None,
        Some(Value::Object(patch_map)) => Some(decode_component_patch(
            patch_map,
            &components_field,
            items,
            component_allowed,
        )?),
        Some(_) => {
            return Err(ItemJsonCodecError::invalid_field(
                components_field,
                "expected a JSON object",
            ));
        }
    };

    let saved = decoded_patch.map(Tag::Compound);
    let canonical = match (
        saved.as_ref(),
        items.and_then(|i| i.component_defaults.get(&id)),
    ) {
        (Some(Tag::Compound(patch)), Some(prototype)) => {
            let mut patch = patch.clone();
            crate::item_data::prototype_patch_for_item(&id, &mut patch, prototype)
                .then_some(Tag::Compound(patch))
        }
        _ => None,
    };
    let (damage, extra) = crate::item_data::decode_stack_components(
        &id,
        canonical.as_ref().or(saved.as_ref()),
        false,
    );

    Ok(ItemStack {
        item: Arc::from(id.as_str()),
        count,
        damage,
        extra,
        stack_id: StackId::NONE,
    })
}

fn decode_component_patch(
    map: &Map<String, Value>,
    prefix: &str,
    items: Option<&Items>,
    component_allowed: &impl Fn(&str) -> bool,
) -> Result<Compound, ItemJsonCodecError> {
    let mut patch = Compound::default();
    for (raw_key, value) in map {
        let entry_field = field_path(prefix, raw_key);
        if let Some(removed) = raw_key.strip_prefix('!') {
            let (ns, path) = horizon_world::datafix::identifier(removed).ok_or_else(|| {
                ItemJsonCodecError::invalid_field(
                    &entry_field,
                    format!("invalid component identifier '{removed}'"),
                )
            })?;
            let id = format!("{ns}:{path}");
            validate_component_id(&id, &entry_field, component_allowed)?;
            if !value.is_object() {
                return Err(ItemJsonCodecError::invalid_field(
                    &entry_field,
                    "expected a JSON object for removed component",
                ));
            }
            patch.insert(
                JavaString::from(format!("!{id}").as_str()),
                Tag::Compound(Compound::default()),
            );
            continue;
        }
        let (ns, path) = horizon_world::datafix::identifier(raw_key).ok_or_else(|| {
            ItemJsonCodecError::invalid_field(
                &entry_field,
                format!("invalid component identifier '{raw_key}'"),
            )
        })?;
        let id = format!("{ns}:{path}");
        validate_component_id(&id, &entry_field, component_allowed)?;
        let decoded = decode_component_value(&id, value, &entry_field, items, component_allowed)?;
        patch.insert(JavaString::from(id.as_str()), decoded);
    }
    Ok(patch)
}

fn validate_component_id(
    id: &str,
    field: &str,
    component_allowed: &impl Fn(&str) -> bool,
) -> Result<(), ItemJsonCodecError> {
    if id == "minecraft:map_post_processing" {
        return Err(ItemJsonCodecError::invalid_field(
            field,
            format!("'{id}' is not a persistent component"),
        ));
    }
    if !component_allowed(id) {
        return Err(ItemJsonCodecError::invalid_field(
            field,
            format!("unknown or non-persistent component '{id}'"),
        ));
    }
    Ok(())
}

fn decode_component_value(
    id: &str,
    value: &Value,
    field: &str,
    items: Option<&Items>,
    component_allowed: &impl Fn(&str) -> bool,
) -> Result<Tag, ItemJsonCodecError> {
    match id {
        "minecraft:use_effects" => {
            let obj = expect_object(value, field)?;
            for key in ["can_sprint", "interact_vibrations"] {
                if let Some(flag) = obj.get(key) {
                    expect_bool(flag, &field_path(field, key))?;
                }
            }
            json_value_to_nbt(value, field)
        }
        "minecraft:damage" | "minecraft:repair_cost" => {
            let n = expect_int(value, field)?;
            if n < 0 {
                return Err(ItemJsonCodecError::invalid_field(
                    field,
                    format!("value must be non-negative: {n}"),
                ));
            }
            Ok(Tag::Int(n))
        }
        "minecraft:max_damage" => {
            let n = expect_int(value, field)?;
            if n < 1 {
                return Err(ItemJsonCodecError::invalid_field(
                    field,
                    format!("value must be positive: {n}"),
                ));
            }
            Ok(Tag::Int(n))
        }
        "minecraft:max_stack_size" => {
            let n = expect_int(value, field)?;
            if !(1..=99).contains(&n) {
                return Err(ItemJsonCodecError::invalid_field(
                    field,
                    format!("value must be within range [1;99]: {n}"),
                ));
            }
            Ok(Tag::Int(n))
        }
        "minecraft:map_id" | "minecraft:dyed_color" => Ok(Tag::Int(expect_int(value, field)?)),
        "minecraft:ominous_bottle_amplifier" => {
            let n = expect_int(value, field)?;
            if !(0..=4).contains(&n) {
                return Err(ItemJsonCodecError::invalid_field(
                    field,
                    format!("value must be within range [0;4]: {n}"),
                ));
            }
            Ok(Tag::Int(n))
        }
        "minecraft:enchantable" => {
            let obj = expect_object(value, field)?;
            let val_field = field_path(field, "value");
            let val = obj.get("value").filter(|v| !v.is_null()).ok_or_else(|| {
                ItemJsonCodecError::invalid_field(&val_field, "missing required field")
            })?;
            let n = expect_int(val, &val_field)?;
            if n < 1 {
                return Err(ItemJsonCodecError::invalid_field(
                    val_field,
                    format!("value must be positive: {n}"),
                ));
            }
            Ok(Tag::compound([("value", Tag::Int(n))]))
        }
        "minecraft:minimum_attack_charge" => {
            let f = expect_f32(value, field)?;
            if !(0.0..=1.0).contains(&f) {
                return Err(ItemJsonCodecError::invalid_field(
                    field,
                    format!("value must be within range [0.0;1.0]: {f}"),
                ));
            }
            Ok(Tag::Float(f.to_bits()))
        }
        "minecraft:potion_duration_scale" => {
            let f = expect_f32(value, field)?;
            if f < 0.0 {
                return Err(ItemJsonCodecError::invalid_field(
                    field,
                    format!("value must be non-negative: {f}"),
                ));
            }
            Ok(Tag::Float(f.to_bits()))
        }
        "minecraft:enchantment_glint_override" => {
            Ok(Tag::Byte(i8::from(expect_bool(value, field)?)))
        }
        "minecraft:unbreakable"
        | "minecraft:glider"
        | "minecraft:intangible_projectile"
        | "minecraft:waxed"
        | "minecraft:creative_slot_lock" => {
            let _ = expect_object(value, field)?;
            Ok(Tag::Compound(Compound::default()))
        }
        "minecraft:custom_name" | "minecraft:item_name" => decode_text_component_json(value, field),
        "minecraft:lore" => {
            let arr = expect_array(value, field)?;
            if arr.len() > 256 {
                return Err(ItemJsonCodecError::invalid_field(
                    field,
                    format!("lore exceeds maximum of 256 lines ({})", arr.len()),
                ));
            }
            let mut out = Vec::with_capacity(arr.len());
            for (i, line) in arr.iter().enumerate() {
                out.push(decode_text_component_json(line, &format!("{field}[{i}]"))?);
            }
            Ok(Tag::List(out))
        }
        "minecraft:enchantments" | "minecraft:stored_enchantments" => {
            let obj = expect_object(value, field)?;
            let mut compound = Compound::default();
            for (raw_ench, level_val) in obj {
                let ench_field = field_path(field, raw_ench);
                let (ns, path) = horizon_world::datafix::identifier(raw_ench).ok_or_else(|| {
                    ItemJsonCodecError::invalid_field(
                        &ench_field,
                        format!("invalid enchantment identifier '{raw_ench}'"),
                    )
                })?;
                let level = expect_int(level_val, &ench_field)?;
                if !(1..=255).contains(&level) {
                    return Err(ItemJsonCodecError::invalid_field(
                        &ench_field,
                        format!("enchantment level must be within range [1;255]: {level}"),
                    ));
                }
                compound.insert(
                    JavaString::from(format!("{ns}:{path}").as_str()),
                    Tag::Int(level),
                );
            }
            Ok(Tag::Compound(compound))
        }
        "minecraft:custom_data" => match value {
            Value::Object(_) => json_value_to_nbt(value, field),
            Value::String(snbt) => {
                let (tag, end) = horizon_core::nbt::parse_snbt(snbt).map_err(|_| {
                    ItemJsonCodecError::invalid_field(field, "invalid SNBT compound")
                })?;
                if !snbt.as_bytes()[end..].iter().all(u8::is_ascii_whitespace)
                    || !matches!(tag, Tag::Compound(_))
                {
                    return Err(ItemJsonCodecError::invalid_field(
                        field,
                        "expected a JSON object or SNBT compound string",
                    ));
                }
                Ok(tag)
            }
            _ => Err(ItemJsonCodecError::invalid_field(
                field,
                "expected a JSON object or SNBT compound string",
            )),
        },
        "minecraft:container" => {
            let arr = expect_array(value, field)?;
            let mut out = Vec::with_capacity(arr.len());
            for (i, entry) in arr.iter().enumerate() {
                let entry_field = format!("{field}[{i}]");
                let obj = expect_object(entry, &entry_field)?;
                let slot_field = field_path(&entry_field, "slot");
                let slot_val = obj.get("slot").filter(|v| !v.is_null()).ok_or_else(|| {
                    ItemJsonCodecError::invalid_field(&slot_field, "missing required field")
                })?;
                let slot = expect_int(slot_val, &slot_field)?;
                if !(0..=255).contains(&slot) {
                    return Err(ItemJsonCodecError::invalid_field(
                        &slot_field,
                        format!("slot must be within range [0;255]: {slot}"),
                    ));
                }
                let item_field = field_path(&entry_field, "item");
                let item_val = obj.get("item").filter(|v| !v.is_null()).ok_or_else(|| {
                    ItemJsonCodecError::invalid_field(&item_field, "missing required field")
                })?;
                let item_tag =
                    decode_nested_template_json(item_val, &item_field, items, component_allowed)?;
                out.push(Tag::compound([
                    ("slot", Tag::Int(slot)),
                    ("item", item_tag),
                ]));
            }
            Ok(Tag::List(out))
        }
        "minecraft:bundle_contents" | "minecraft:charged_projectiles" => {
            let arr = expect_array(value, field)?;
            let mut out = Vec::with_capacity(arr.len());
            for (i, entry) in arr.iter().enumerate() {
                out.push(decode_nested_template_json(
                    entry,
                    &format!("{field}[{i}]"),
                    items,
                    component_allowed,
                )?);
            }
            Ok(Tag::List(out))
        }
        "minecraft:use_remainder" => {
            decode_nested_template_json(value, field, items, component_allowed)
        }
        "minecraft:food" => {
            let obj = expect_object(value, field)?;
            let mut compound = Compound::default();
            let nutrition_field = field_path(field, "nutrition");
            let nutrition_val = obj
                .get("nutrition")
                .filter(|v| !v.is_null())
                .ok_or_else(|| {
                    ItemJsonCodecError::invalid_field(&nutrition_field, "missing required field")
                })?;
            let nutrition = expect_int(nutrition_val, &nutrition_field)?;
            if nutrition < 0 {
                return Err(ItemJsonCodecError::invalid_field(
                    &nutrition_field,
                    format!("value must be non-negative: {nutrition}"),
                ));
            }
            compound.insert(JavaString::from("nutrition"), Tag::Int(nutrition));

            let saturation_field = field_path(field, "saturation");
            let saturation_val =
                obj.get("saturation")
                    .filter(|v| !v.is_null())
                    .ok_or_else(|| {
                        ItemJsonCodecError::invalid_field(
                            &saturation_field,
                            "missing required field",
                        )
                    })?;
            let saturation = expect_f32(saturation_val, &saturation_field)?;
            compound.insert(
                JavaString::from("saturation"),
                Tag::Float(saturation.to_bits()),
            );

            let can_always_eat_field = field_path(field, "can_always_eat");
            if let Some(val) = obj.get("can_always_eat").filter(|v| !v.is_null()) {
                let b = expect_bool(val, &can_always_eat_field)?;
                compound.insert(JavaString::from("can_always_eat"), Tag::Byte(i8::from(b)));
            }
            Ok(Tag::Compound(compound))
        }
        "minecraft:item_model" | "minecraft:tooltip_style" | "minecraft:note_block_sound" => {
            let s = expect_str(value, field)?;
            let (ns, path) = horizon_world::datafix::identifier(s).ok_or_else(|| {
                ItemJsonCodecError::invalid_field(field, format!("invalid identifier '{s}'"))
            })?;
            Ok(Tag::String(JavaString::from(
                format!("{ns}:{path}").as_str(),
            )))
        }
        "minecraft:rarity" => {
            let s = expect_str(value, field)?;
            if !matches!(s, "common" | "uncommon" | "rare" | "epic") {
                return Err(ItemJsonCodecError::invalid_field(
                    field,
                    format!("unknown rarity '{s}'"),
                ));
            }
            Ok(Tag::String(JavaString::from(s)))
        }
        _ => {
            if value.is_null() {
                return Err(ItemJsonCodecError::invalid_field(
                    field,
                    "component value cannot be null",
                ));
            }
            json_value_to_nbt(value, field)
        }
    }
}

fn decode_nested_template_json(
    value: &Value,
    field: &str,
    items: Option<&Items>,
    component_allowed: &impl Fn(&str) -> bool,
) -> Result<Tag, ItemJsonCodecError> {
    let obj = expect_object(value, field)?;
    let stack = decode_stack_object(obj, field, items, component_allowed)?;
    Ok(match items {
        Some(items) => crate::item_nbt::item_to_nbt_with_items(&stack, items),
        None => crate::item_nbt::item_to_nbt(&stack),
    })
}

fn decode_text_component_json(value: &Value, field: &str) -> Result<Tag, ItemJsonCodecError> {
    match value {
        Value::String(s) => Ok(Tag::String(JavaString::from(s.as_str()))),
        Value::Array(items) => {
            if items.is_empty() {
                return Err(ItemJsonCodecError::invalid_field(
                    field,
                    "text component list must not be empty",
                ));
            }
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                out.push(decode_text_component_json(item, &format!("{field}[{i}]"))?);
            }
            Ok(Tag::List(out))
        }
        Value::Object(obj) => {
            let mut compound = Compound::default();
            for (k, v) in obj {
                if v.is_null() {
                    continue;
                }
                let sub = field_path(field, k);
                let tag = match k.as_str() {
                    "bold" | "italic" | "underlined" | "strikethrough" | "obfuscated"
                    | "interpret" => Tag::Byte(i8::from(expect_bool(v, &sub)?)),
                    "extra" => {
                        let arr = expect_array(v, &sub)?;
                        let mut out = Vec::with_capacity(arr.len());
                        for (i, item) in arr.iter().enumerate() {
                            out.push(decode_text_component_json(item, &format!("{sub}[{i}]"))?);
                        }
                        Tag::List(out)
                    }
                    "separator" => decode_text_component_json(v, &sub)?,
                    _ => json_value_to_nbt(v, &sub)?,
                };
                compound.insert(JavaString::from(k.as_str()), tag);
            }
            Ok(Tag::Compound(compound))
        }
        _ => Err(ItemJsonCodecError::invalid_field(
            field,
            "expected a string, array, or JSON object for text component",
        )),
    }
}

fn json_value_to_nbt(value: &Value, field: &str) -> Result<Tag, ItemJsonCodecError> {
    Ok(match value {
        Value::Null => {
            return Err(ItemJsonCodecError::invalid_field(
                field,
                "unexpected null value",
            ));
        }
        Value::Bool(b) => Tag::Byte(i8::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                match i32::try_from(i) {
                    Ok(v) => Tag::Int(v),
                    Err(_) => Tag::Long(i),
                }
            } else if let Some(u) = n.as_u64() {
                match i64::try_from(u) {
                    Ok(v) => Tag::Long(v),
                    Err(_) => Tag::Double((u as f64).to_bits()),
                }
            } else {
                let d = n.as_f64().ok_or_else(|| {
                    ItemJsonCodecError::invalid_field(field, "number is not representable")
                })?;
                Tag::Double(d.to_bits())
            }
        }
        Value::String(s) => Tag::String(JavaString::from(s.as_str())),
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for (i, item) in arr.iter().enumerate() {
                out.push(json_value_to_nbt(item, &format!("{field}[{i}]"))?);
            }
            Tag::List(out)
        }
        Value::Object(obj) => {
            let mut compound = Compound::default();
            for (k, v) in obj {
                let sub = field_path(field, k);
                compound.insert(JavaString::from(k.as_str()), json_value_to_nbt(v, &sub)?);
            }
            Tag::Compound(compound)
        }
    })
}

fn expect_object<'a>(
    value: &'a Value,
    field: &str,
) -> Result<&'a Map<String, Value>, ItemJsonCodecError> {
    value
        .as_object()
        .ok_or_else(|| ItemJsonCodecError::invalid_field(field, "expected a JSON object"))
}

fn expect_array<'a>(value: &'a Value, field: &str) -> Result<&'a Vec<Value>, ItemJsonCodecError> {
    value
        .as_array()
        .ok_or_else(|| ItemJsonCodecError::invalid_field(field, "expected a JSON array"))
}

fn expect_str<'a>(value: &'a Value, field: &str) -> Result<&'a str, ItemJsonCodecError> {
    value
        .as_str()
        .ok_or_else(|| ItemJsonCodecError::invalid_field(field, "expected a string"))
}

fn expect_bool(value: &Value, field: &str) -> Result<bool, ItemJsonCodecError> {
    value
        .as_bool()
        .ok_or_else(|| ItemJsonCodecError::invalid_field(field, "expected a boolean"))
}

fn expect_int(value: &Value, field: &str) -> Result<i32, ItemJsonCodecError> {
    let Value::Number(n) = value else {
        return Err(ItemJsonCodecError::invalid_field(
            field,
            "expected an integer",
        ));
    };
    let i = n
        .as_i64()
        .ok_or_else(|| ItemJsonCodecError::invalid_field(field, "expected an integer"))?;
    i32::try_from(i).map_err(|_| {
        ItemJsonCodecError::invalid_field(field, format!("integer out of 32-bit range: {i}"))
    })
}

fn expect_f32(value: &Value, field: &str) -> Result<f32, ItemJsonCodecError> {
    let Value::Number(n) = value else {
        return Err(ItemJsonCodecError::invalid_field(
            field,
            "expected a number",
        ));
    };
    let d = n
        .as_f64()
        .ok_or_else(|| ItemJsonCodecError::invalid_field(field, "expected a finite number"))?;
    let f = d as f32;
    if !f.is_finite() {
        return Err(ItemJsonCodecError::invalid_field(
            field,
            "expected a finite float",
        ));
    }
    Ok(f)
}

#[cfg(test)]
mod tests;
