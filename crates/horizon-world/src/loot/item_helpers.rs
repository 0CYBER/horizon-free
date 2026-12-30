//! Item value effects, slot helpers, dye/potion/attribute/firework builders and list operations.
use super::*;

/// The most a table's read of an enchantment level counts as. A mod can answer
/// any level, and what it answers drives loops: a stack of that size splits one
/// stack at a time, and a binomial bonus draws once a level. `ItemEnchantments`
/// keeps vanilla's levels to 255, so vanilla's rolls never reach this.
pub const MAX_LOOT_LEVEL: i32 = 1024;
/// What a roll asks when it reads an attacker's enchantment level (NeoForge's
/// `EnchantedEntityLootEvent`): given the roll's random, the enchantment's id
/// and the level, the level to use. The random is the roll's own: whoever
/// answers can put it back in its home first, so draws made meanwhile keep
/// their order.
pub type EnchantedLevel<'a, R> = dyn FnMut(&mut R, &str, i32) -> i32 + 'a;
/// `EquipmentSlot.VALUES` order.
pub const EQUIPMENT_SLOTS: [&str; 8] = [
    "mainhand", "offhand", "feet", "legs", "chest", "head", "body", "saddle",
];
/// `EquipmentSlotGroup.test`.
pub(super) fn slot_in_group(slot: &str, group: &str) -> bool {
    match group {
        "any" => true,
        "hand" => slot == "mainhand" || slot == "offhand",
        "armor" => matches!(slot, "feet" | "legs" | "chest" | "head" | "body"),
        _ => slot == group,
    }
}
/// `SlotRanges`' equipment ranges, as the `LootEntity.equipment` names they
/// cover. The container, ender chest, mob and horse inventories and a
/// player's cursor and crafting grid are slots a loot context's entity does
/// not expose, so a range naming those matches nothing.
pub(super) fn slot_range_equipment(range: &str) -> &'static [&'static str] {
    match range {
        "weapon" | "weapon.mainhand" => &["mainhand"],
        "weapon.offhand" => &["offhand"],
        "weapon.*" => &["mainhand", "offhand"],
        "armor.head" => &["head"],
        "armor.chest" => &["chest"],
        "armor.legs" => &["legs"],
        "armor.feet" => &["feet"],
        "armor.body" => &["body"],
        "armor.*" => &["head", "chest", "legs", "feet", "body"],
        "saddle" => &["saddle"],
        _ => &[],
    }
}
/// The item a recipe's `result` names. `ItemStackTemplate.CODEC` and `TransmuteResult.CODEC`
/// read a stack's fields (`id`, `count`, `components`) or, as their alternative, a bare item id
/// (`Item.CODEC`): `"result": {"id": "mod:item"}` and `"result": "mod:item"` are the same item.
/// `Item.CODEC` reads the id through `Identifier.CODEC`, which is `Identifier.parse`: an id
/// written without a namespace (`"stick"`, `":stick"`) names `minecraft:stick`. The id is
/// canonical here, where the parse boundary is, so everything downstream that compares or sends
/// it already holds the name the item table knows. An id `Identifier.parse` refuses is returned
/// as written: whether such a recipe loads is the load's question, not this read's.
/// None for a stack without an `id` and for anything else, such as the `item` key of older
/// versions.
pub fn recipe_result_id(result: &Value) -> Option<String> {
    let id = match result {
        Value::String(id) => id,
        Value::Object(fields) => fields.get("id")?.as_str()?,
        _ => return None,
    };
    Some(parse_or_keep(id))
}
/// `Ingredient.CODEC` (`HolderSetCodec`): each id or `#tag` a smelting recipe's
/// ingredient names is read through `Identifier.parse` (`TagKey.hashedCodec` for
/// tags, `Item.CODEC` for items), so a bare one names `minecraft`'s. Canonical
/// here, at the load boundary, so `furnace_smelt`'s `item_in` matches the
/// canonical stack id and the tag table's canonical keys. An id `Identifier.parse`
/// refuses is kept as written, as `recipe_result_id` does.
pub(super) fn canonical_ingredient(v: &Value) -> Value {
    let canonical = |s: &str| match s.strip_prefix('#') {
        Some(tag) => format!("#{}", parse_or_keep(tag)),
        None => parse_or_keep(s),
    };
    match v {
        Value::String(s) => Value::String(canonical(s)),
        Value::Array(a) => Value::Array(
            a.iter()
                .map(|e| match e {
                    Value::String(s) => Value::String(canonical(s)),
                    other => other.clone(),
                })
                .collect(),
        ),
        other => other.clone(),
    }
}
/// `LevelBasedValue.calculate`.
pub fn level_value(v: &Value, level: i32) -> f32 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.) as f32,
        Value::Object(_) => match &*full(v["type"].as_str().unwrap_or("")) {
            "minecraft:linear" => {
                level_value(&v["base"], level)
                    + level_value(&v["per_level_above_first"], level) * (level - 1) as f32
            }
            "minecraft:constant" => level_value(&v["value"], level),
            "minecraft:clamped" => {
                let value = level_value(&v["value"], level);
                let min = v["min"].as_f64().unwrap_or(0.) as f32;
                let max = v["max"].as_f64().unwrap_or(0.) as f32;
                // Math.clamp: a NaN stays NaN. Unlike `f32::clamp`, min > max does not panic.
                if value < min {
                    min
                } else if value > max {
                    max
                } else {
                    value
                }
            }
            "minecraft:fraction" => {
                let denominator = level_value(&v["denominator"], level);
                if denominator == 0. {
                    0.
                } else {
                    level_value(&v["numerator"], level) / denominator
                }
            }
            "minecraft:exponent" => {
                let base = f64::from(level_value(&v["base"], level));
                horizon_core::jmath::pow(base, f64::from(level_value(&v["power"], level))) as f32
            }
            "minecraft:levels_squared" => {
                (level * level) as f32 + v["added"].as_f64().unwrap_or(0.) as f32
            }
            "minecraft:lookup" => {
                let values = v["values"].as_array().map_or(&[][..], Vec::as_slice);
                match values.get((level - 1).max(0) as usize) {
                    Some(x) if level >= 1 => x.as_f64().unwrap_or(0.) as f32,
                    _ => level_value(&v["fallback"], level),
                }
            }
            _ => 0.,
        },
        _ => 0.,
    }
}
/// `EnchantmentValueEffect.process`.
pub fn apply_value_effect(
    effect: &Value,
    level: i32,
    random: &mut impl RandomSource,
    value: f32,
) -> f32 {
    use horizon_core::jmath;
    let read = |field: &str| level_value(&effect[field], level);
    match effect["type"].as_str().unwrap_or("") {
        "minecraft:add" => value + read("value"),
        "minecraft:multiply" => value * read("factor"),
        "minecraft:set" => read("value"),
        "minecraft:exponential" => {
            let factor = jmath::pow(read("base").into(), read("exponent").into());
            (f64::from(value) * factor) as f32
        }
        "minecraft:remove_binomial" => {
            let p = read("chance");
            // Normal approximation for large counts (written as vanilla's negated tests).
            let large = value > 128.0 && value * p >= 20.0 && value * (1.0 - p) >= 20.0;
            let removed = if large {
                let miu = f64::from(value * p).floor();
                let sigma = f64::from(value * p * (1.0 - p)).sqrt();
                (jmath::round(miu + random.next_gaussian() * sigma) as i32).clamp(0, value as i32)
            } else {
                // One draw for each `i < value`: a fraction counts as a whole one.
                (0..value.ceil() as i32)
                    .filter(|_| random.next_float() < p)
                    .count() as i32
            };
            value - removed as f32
        }
        "minecraft:all_of" => effect["effects"]
            .as_array()
            .into_iter()
            .flatten()
            .fold(value, |v, e| apply_value_effect(e, level, random, v)),
        _ => value,
    }
}

/// `MinMaxBounds.Ints.matches` (a number or `{min, max}`).
pub(super) fn int_bounds(v: &Value, value: i32) -> bool {
    match v {
        Value::Null => true,
        Value::Number(n) => n.as_i64() == Some(i64::from(value)),
        Value::Object(o) => {
            o.get("min")
                .and_then(Value::as_i64)
                .is_none_or(|m| i64::from(value) >= m)
                && o.get("max")
                    .and_then(Value::as_i64)
                    .is_none_or(|m| i64::from(value) <= m)
        }
        _ => false,
    }
}

/// `ListOperation`: the list a `set_*` function's `values` and `mode` ask
/// for over the list the component already had - `replace_all`,
/// `replace_section` (`offset` and an optional `size`, default the new
/// values'), `insert` at `offset`, or `append`. An offset past the end is
/// logged and changes nothing in vanilla; it does the same here.
/// `ListOperation.apply` (public for the items engine's loot functions,
/// which apply the same operations to typed component lists).
pub fn list_operation<T: Clone>(
    spec: &Value,
    existing: Vec<T>,
    draw: impl FnMut(&Value) -> T,
) -> Vec<T> {
    list_operation_capped(spec, existing, usize::MAX, draw)
}

/// The same with the codec max size (`ListOperation.codec`): the values are
/// limited to it, and an append, insert or section replacement that would
/// grow the list past it is logged and ignored in vanilla, so the original
/// list is returned here.
pub fn list_operation_capped<T: Clone>(
    spec: &Value,
    existing: Vec<T>,
    max_size: usize,
    mut draw: impl FnMut(&Value) -> T,
) -> Vec<T> {
    let values: Vec<T> = (spec["values"].as_array().into_iter().flatten())
        .take(max_size)
        .map(&mut draw)
        .collect();
    let offset = spec["offset"].as_i64().unwrap_or(0).max(0) as usize;
    // A section replacement or an insertion past the end is logged and ignored.
    let fits = offset <= existing.len();
    match spec["mode"].as_str().unwrap_or("replace_all") {
        "append" if existing.len().saturating_add(values.len()) <= max_size => {
            existing.into_iter().chain(values).collect()
        }
        "append" => existing,
        "insert" if fits && existing.len().saturating_add(values.len()) <= max_size => {
            let mut out = existing;
            let tail = out.split_off(offset);
            out.extend(values);
            out.extend(tail);
            out
        }
        "replace_section" if fits => {
            let size = (spec["size"].as_i64()).map_or(values.len(), |s| s.max(0) as usize);
            let tail_at = (offset + size).min(existing.len());
            if offset
                .saturating_add(values.len())
                .saturating_add(existing.len() - tail_at)
                > max_size
            {
                existing
            } else {
                let mut out = existing;
                let tail = out.split_off(tail_at);
                out.truncate(offset);
                out.extend(values);
                out.extend(tail);
                out
            }
        }
        "insert" | "replace_section" => existing,
        // `replace_all`, and a mode the codec refuses
        _ => values,
    }
}

/// `LimitCount.run`: `count` kept in `limit`, which is one number (both
/// bounds) or a `min` and a `max`, each a number provider `int` draws.
/// Shared with the items engine.
pub fn limited_count(limit: &Value, count: i32, mut int: impl FnMut(&Value) -> i32) -> i32 {
    if limit.is_number() || limit.get("type").is_some() {
        return int(limit);
    }
    let mut bound = |key: &str| (!limit[key].is_null()).then(|| int(&limit[key]));
    let min = bound("min").unwrap_or(i32::MIN);
    // `IntLimit.clamp`: bounds that cross meet at the minimum.
    let max = bound("max").unwrap_or(i32::MAX).max(min);
    count.clamp(min, max)
}

/// `DyeColor.getTextureDiffuseColor` in `DyeColor.VALUES` order (white to
/// black): what `DyedItemColor.applyDyes` mixes.
pub const DYE_TEXTURE_DIFFUSE: [i32; 16] = [
    16383998, 16351261, 13061821, 3847130, 16701501, 8439583, 15961002, 4673362, 10329495, 1481884,
    8991416, 3949738, 8606770, 6192150, 11546150, 1908001,
];

/// `DyedItemColor.applyDyes`: the current colour (when the stack has one)
/// and each picked dye, averaged per channel and scaled so the brightest
/// channel keeps the average brightness, as the crafting mixing does.
pub fn apply_dyes(current: Option<i32>, dyes: &[usize]) -> i32 {
    let (mut r, mut g, mut b, mut intensity, mut n) = (0i32, 0i32, 0i32, 0i32, 0i32);
    let mut add = |rgb: i32| {
        let (red, green, blue) = (rgb >> 16 & 255, rgb >> 8 & 255, rgb & 255);
        intensity += red.max(green.max(blue));
        r += red;
        g += green;
        b += blue;
        n += 1;
    };
    if let Some(c) = current {
        add(c);
    }
    for d in dyes {
        add(DYE_TEXTURE_DIFFUSE[*d]);
    }
    let (red, green, blue) = (r / n, g / n, b / n);
    let average = intensity as f32 / n as f32;
    let brightest = red.max(green.max(blue)) as f32;
    let scale = |c: i32| (c as f32 * average / brightest) as i32;
    scale(red) << 16 | scale(green) << 8 | scale(blue)
}

/// The potion registry's own entries in registration order
/// (`Potions.bootstrap`): what `set_random_potion` without `options`
/// picks from. A data pack's own potions are not registered here, so they
/// can only be picked through an explicit `options` set.
pub const VANILLA_POTIONS: &[&str] = &[
    "minecraft:water",
    "minecraft:mundane",
    "minecraft:thick",
    "minecraft:awkward",
    "minecraft:night_vision",
    "minecraft:long_night_vision",
    "minecraft:invisibility",
    "minecraft:long_invisibility",
    "minecraft:leaping",
    "minecraft:long_leaping",
    "minecraft:strong_leaping",
    "minecraft:fire_resistance",
    "minecraft:long_fire_resistance",
    "minecraft:swiftness",
    "minecraft:long_swiftness",
    "minecraft:strong_swiftness",
    "minecraft:slowness",
    "minecraft:long_slowness",
    "minecraft:strong_slowness",
    "minecraft:turtle_master",
    "minecraft:long_turtle_master",
    "minecraft:strong_turtle_master",
    "minecraft:water_breathing",
    "minecraft:long_water_breathing",
    "minecraft:healing",
    "minecraft:strong_healing",
    "minecraft:harming",
    "minecraft:strong_harming",
    "minecraft:poison",
    "minecraft:long_poison",
    "minecraft:strong_poison",
    "minecraft:regeneration",
    "minecraft:long_regeneration",
    "minecraft:strong_regeneration",
    "minecraft:strength",
    "minecraft:long_strength",
    "minecraft:strong_strength",
    "minecraft:weakness",
    "minecraft:long_weakness",
    "minecraft:luck",
    "minecraft:slow_falling",
    "minecraft:long_slow_falling",
    "minecraft:wind_charged",
    "minecraft:weaving",
    "minecraft:oozing",
    "minecraft:infested",
    "minecraft:freezing",
    "minecraft:long_freezing",
];

/// One `set_attributes` modifier row `(modifier id, attribute id,
/// operation, amount, slot group)`; amounts are drawn providers' floats
/// widened, seeded rows keep their saved doubles.
pub type AttributeAddition = (String, String, String, f64, String);

/// The rows of an `attribute_modifiers` component tag, an entry missing a
/// field skipped, as `ItemAttributeModifiers.CODEC` reads them.
pub fn attribute_rows_from_tag(tag: &Tag) -> Vec<AttributeAddition> {
    let Tag::List(entries) = tag else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for e in entries {
        let text = |k: &str| match e.get(k) {
            Some(Tag::String(s)) => Some(s.to_string_lossy()),
            _ => None,
        };
        let amount = match e.get("amount") {
            Some(Tag::Double(bits)) => f64::from_bits(*bits),
            Some(Tag::Float(bits)) => f64::from(f32::from_bits(*bits)),
            Some(Tag::Int(v)) => f64::from(*v),
            Some(Tag::Long(v)) => *v as f64,
            Some(Tag::Short(v)) => f64::from(*v),
            Some(Tag::Byte(v)) => f64::from(*v),
            _ => continue,
        };
        if let (Some(attribute), Some(id), Some(operation)) =
            (text("type"), text("id"), text("operation"))
        {
            rows.push((
                id,
                attribute,
                operation,
                amount,
                text("slot").unwrap_or_else(|| "any".to_owned()),
            ));
        }
    }
    rows
}

/// `SetAttributesFunction.updateModifiers` over the stack's effective
/// modifiers `seed` (its own component, else its item type's defaults):
/// `replace` starts from none instead, and each addition drops the
/// entries with its attribute and id (`withModifierAdded`), then appends.
pub fn attribute_modifiers_tag(
    seed: &[AttributeAddition],
    replace: bool,
    additions: &[AttributeAddition],
) -> Tag {
    let mut rows: Vec<AttributeAddition> = if replace { Vec::new() } else { seed.to_vec() };
    for addition in additions {
        rows.retain(|(id, attribute, ..)| !(id == &addition.0 && attribute == &addition.1));
        rows.push(addition.clone());
    }
    Tag::List(
        rows.iter()
            .map(|(id, attribute, operation, amount, slot)| {
                Tag::compound([
                    ("type", Tag::String(attribute.as_str().into())),
                    ("slot", Tag::String(slot.as_str().into())),
                    ("id", Tag::String(id.as_str().into())),
                    ("amount", Tag::Double(amount.to_bits())),
                    ("operation", Tag::String(operation.as_str().into())),
                ])
            })
            .collect(),
    )
}

/// One `FireworkExplosion` read from its saved component tag.
pub struct ExplosionParts {
    pub shape: String,
    pub colors: Vec<i32>,
    pub fade_colors: Vec<i32>,
    pub trail: bool,
    pub twinkle: bool,
}
impl Default for ExplosionParts {
    fn default() -> Self {
        Self {
            shape: "small_ball".to_owned(),
            colors: Vec::new(),
            fade_colors: Vec::new(),
            trail: false,
            twinkle: false,
        }
    }
}
/// `FireworkExplosion`'s saved form (`explosion_tag` in the items engine):
/// the shape always, the colour lists and flags only when they differ
/// from the empty/false defaults.
pub fn explosion_tag(parts: &ExplosionParts) -> Tag {
    let colors = |c: &[i32]| Tag::List(c.iter().map(|c| Tag::Int(*c)).collect());
    let mut fields = vec![("shape", Tag::String(parts.shape.as_str().into()))];
    if !parts.colors.is_empty() {
        fields.push(("colors", colors(&parts.colors)));
    }
    if !parts.fade_colors.is_empty() {
        fields.push(("fade_colors", colors(&parts.fade_colors)));
    }
    if parts.trail {
        fields.push(("has_trail", Tag::Byte(1)));
    }
    if parts.twinkle {
        fields.push(("has_twinkle", Tag::Byte(1)));
    }
    Tag::compound(fields)
}
/// A `FireworkExplosion` JSON object (the `set_firework_explosion` fields:
/// every one optional, defaulting as the value's codec does).
pub fn explosion_from_json(v: &Value) -> ExplosionParts {
    let ints = |key: &str| match v[key].as_array() {
        Some(list) => list
            .iter()
            .filter_map(Value::as_i64)
            .map(|n| n as i32)
            .collect(),
        None => Vec::new(),
    };
    ExplosionParts {
        shape: v["shape"].as_str().unwrap_or("small_ball").to_owned(),
        colors: ints("colors"),
        fade_colors: ints("fade_colors"),
        trail: v["has_trail"].as_bool().unwrap_or(false),
        twinkle: v["has_twinkle"].as_bool().unwrap_or(false),
    }
}
/// The parts of a saved `firework_explosion` tag (or of one entry of a
/// `fireworks` component's `explosions` list).
pub fn explosion_parts(tag: &Tag) -> ExplosionParts {
    let ints = |key: &str| match tag.get(key) {
        Some(Tag::List(list)) => list
            .iter()
            .filter_map(|t| match t {
                Tag::Int(v) => Some(*v),
                Tag::Byte(v) => Some(i32::from(*v)),
                Tag::Short(v) => Some(i32::from(*v)),
                _ => None,
            })
            .collect(),
        Some(Tag::IntArray(values)) => values.clone(),
        _ => Vec::new(),
    };
    let flag = |key: &str| matches!(tag.get(key), Some(Tag::Byte(1)));
    ExplosionParts {
        shape: match tag.get("shape") {
            Some(Tag::String(s)) => s.to_string_lossy(),
            _ => "small_ball".to_owned(),
        },
        colors: ints("colors"),
        fade_colors: ints("fade_colors"),
        trail: flag("has_trail"),
        twinkle: flag("has_twinkle"),
    }
}

/// Whether the provider `value` is in `range`: one number provider it must
/// equal, or a `min` and a `max`, each a provider `draw` reads. With neither
/// bound the value is not drawn. Shared with the items engine.
pub fn value_in_range<T: PartialOrd>(
    range: &Value,
    value: &Value,
    mut draw: impl FnMut(&Value) -> T,
) -> bool {
    if range.is_number() || range.is_string() || range.get("type").is_some() {
        return draw(value) == draw(range);
    }
    if range["min"].is_null() && range["max"].is_null() {
        return true;
    }
    let value = draw(value);
    (range["min"].is_null() || value >= draw(&range["min"]))
        && (range["max"].is_null() || value <= draw(&range["max"]))
}
