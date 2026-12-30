use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Vanilla blocks by their sorted property names, under their 26.3 ids.
const TEMPLATES: &[(&str, &str)] = &[
    ("", "minecraft:stone"),
    ("axis", "minecraft:oak_log"),
    ("type,waterlogged", "minecraft:oak_slab"),
    ("facing,half,shape,waterlogged", "minecraft:oak_stairs"),
    ("facing,half,hinge,open,powered", "minecraft:oak_door"),
    (
        "facing,half,open,powered,waterlogged",
        "minecraft:oak_trapdoor",
    ),
    ("east,north,south,waterlogged,west", "minecraft:oak_fence"),
    ("east,north,south,waterlogged,west", "minecraft:glass_pane"),
    (
        "east,north,south,up,waterlogged,west",
        "minecraft:cobblestone_wall",
    ),
    ("facing,in_wall,open,powered", "minecraft:oak_fence_gate"),
    ("face,facing,powered", "minecraft:oak_button"),
    ("powered", "minecraft:oak_pressure_plate"),
    ("facing", "minecraft:carved_pumpkin"),
    ("facing,lit", "minecraft:furnace"),
    ("lit", "minecraft:redstone_lamp"),
    ("waterlogged", "minecraft:iron_chain"),
    ("age", "minecraft:wheat"),
    ("distance,persistent,waterlogged", "minecraft:oak_leaves"),
    ("stage", "minecraft:oak_sapling"),
];

/// A guess without the oracle: the template whose properties include the
/// blockstate's with the fewest left over (a blockstate may leave out what
/// its models ignore, such as `powered` or `waterlogged`), the block's name
/// breaking ties (`_pane`, `_gate`, `_trapdoor`).
pub fn template(name: &str, properties: &BTreeSet<String>) -> Option<&'static str> {
    let fits = TEMPLATES.iter().filter_map(|(k, t)| {
        let have: BTreeSet<&str> = k.split(',').filter(|p| !p.is_empty()).collect();
        properties
            .iter()
            .all(|p| have.contains(p.as_str()))
            .then(|| (have.len() - properties.len(), *t))
    });
    let hint = |t: &str| {
        let kind = t.rsplit('_').next().unwrap_or(t);
        !name.ends_with(&format!("_{kind}"))
    };
    fits.min_by_key(|&(extra, t)| (extra, hint(t)))
        .map(|(_, t)| t)
}

/// [`template`] for a blockstate file. A wall's sides are `none`, `low` or
/// `tall`; sides and `up` that are `true` or `false` are a vine's (Chipped's
/// vines), which the names alone take for a wall.
pub fn block_template(name: &str, blockstate: &Value) -> Option<&'static str> {
    let t = template(name, &properties(blockstate))?;
    let boolean = ["north", "east", "south", "west"]
        .iter()
        .flat_map(|side| values(blockstate, side))
        .any(|v| v == "true" || v == "false");
    Some(if t == "minecraft:cobblestone_wall" && boolean {
        "minecraft:vine"
    } else {
        t
    })
}

/// The values a blockstate file tests a property for.
fn values(blockstate: &Value, property: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for key in blockstate["variants"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, _)| k)
    {
        for pair in key.split(',') {
            if let Some((k, v)) = pair.split_once('=')
                && k == property
            {
                out.insert(v.to_owned());
            }
        }
    }
    for part in blockstate["multipart"].as_array().into_iter().flatten() {
        let when = &part["when"];
        let mut conditions: Vec<&Value> = vec![when];
        for or in ["OR", "AND"] {
            conditions.extend(when[or].as_array().into_iter().flatten());
        }
        for v in conditions.iter().filter_map(|c| c[property].as_str()) {
            out.extend(v.trim_start_matches('!').split('|').map(str::to_owned));
        }
    }
    out
}

/// The property names a blockstate file uses.
pub fn properties(blockstate: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut add = |pairs: &str| {
        for pair in pairs.split(',').filter(|p| !p.is_empty()) {
            out.insert(pair.split('=').next().unwrap_or(pair).to_owned());
        }
    };
    for key in blockstate["variants"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, _)| k)
    {
        add(key);
    }
    for part in blockstate["multipart"].as_array().into_iter().flatten() {
        let when = &part["when"];
        let mut conditions: Vec<&Value> = vec![when];
        for or in ["OR", "AND"] {
            conditions.extend(when[or].as_array().into_iter().flatten());
        }
        for c in conditions {
            for (k, _) in c.as_object().into_iter().flatten() {
                if k != "OR" && k != "AND" {
                    out.insert(k.clone());
                }
            }
        }
    }
    out
}

/// The fields the game reads the others from in one of NeoForge's ingredients that are made of
/// others; empty for any other ingredient.
pub(super) fn parts(o: &serde_json::Map<String, Value>) -> &'static [&'static str] {
    let kind = o.get("neoforge:ingredient_type").or_else(|| o.get("type"));
    match kind.and_then(Value::as_str) {
        Some("neoforge:compound" | "neoforge:intersection") if o.contains_key("children") => {
            &["children"]
        }
        Some("neoforge:compound" | "neoforge:intersection") => &["ingredients"],
        Some("neoforge:difference") => &["base", "subtracted"],
        _ => &[],
    }
}

/// A 1.21.1 ingredient (`{"item": id}`, `{"tag": t}` or a list of those) as
/// 26.3's (`"id"`, `"#t"`, `["id", ...]`); one already in 26.3's form as it
/// is. NeoForge's combined ones keep their kind, with their parts upgraded.
/// `None` for what has no 26.3 form (other custom ingredient types, tags
/// inside lists).
pub fn ingredient(v: &Value) -> Option<Value> {
    match v {
        Value::String(_) => Some(v.clone()),
        Value::Object(o) if !parts(o).is_empty() => {
            let mut out = o.clone();
            for (field, part) in out
                .iter_mut()
                .filter(|(k, _)| parts(o).contains(&k.as_str()))
            {
                // `children` are ingredients each; the others are one, which may be a list of items.
                *part = match part.as_array() {
                    Some(all) if matches!(field.as_str(), "children" | "ingredients") => {
                        all.iter().map(ingredient).collect::<Option<_>>()?
                    }
                    _ => ingredient(part)?,
                };
            }
            Some(Value::Object(out))
        }
        Value::Object(o) if o.len() == 1 => {
            if let Some(Value::String(id)) = o.get("item") {
                Some(json!(id))
            } else if let Some(Value::String(tag)) = o.get("tag") {
                Some(json!(format!("#{tag}")))
            } else {
                None
            }
        }
        Value::Array(list) => {
            let ids: Option<Vec<Value>> = list
                .iter()
                .map(|x| match x {
                    // 26.3's own list: item ids (a tag can't be in one).
                    Value::String(id) if !id.starts_with('#') => Some(x.clone()),
                    _ => x
                        .get("item")
                        .filter(|_| x.as_object().is_some_and(|o| o.len() == 1))
                        .cloned(),
                })
                .collect();
            match ids? {
                ids if ids.len() == 1 => ids.into_iter().next(),
                ids => Some(Value::Array(ids)),
            }
        }
        _ => None,
    }
}

/// A vanilla recipe upgraded in place; `false` (unchanged) when it is not
/// a vanilla type or one of its ingredients has no 26.3 form.
pub fn upgrade_recipe(recipe: &mut Value) -> bool {
    let kind = recipe["type"].as_str().unwrap_or("");
    if !kind.starts_with("minecraft:") || recipe.get("neoforge:conditions").is_some() {
        return false;
    }
    let mut out = recipe.clone();
    if let Some(key) = out.get_mut("key").and_then(Value::as_object_mut) {
        for v in key.values_mut() {
            let Some(new) = ingredient(v) else {
                return false;
            };
            *v = new;
        }
    }
    if let Some(list) = out.get_mut("ingredients").and_then(Value::as_array_mut) {
        for v in list.iter_mut() {
            let Some(new) = ingredient(v) else {
                return false;
            };
            *v = new;
        }
    }
    for field in ["ingredient", "base", "addition", "template"] {
        if let Some(v) = out.get_mut(field) {
            let Some(new) = ingredient(v) else {
                return false;
            };
            *v = new;
        }
    }
    *recipe = out;
    true
}

/// Block and item ids vanilla renamed after 1.21.1, as its datafixers
/// rename them in worlds (DataVersion 4541: the chain became the iron chain
/// when copper chains came in). A data file naming the old id fails to load
/// in 26.3: a recipe, a loot entry, a processor's block match.
const RENAMED_IDS: [(&str, &str); 1] = [("minecraft:chain", "minecraft:iron_chain")];

/// A 1.21.1 block or item id under its 26.3 name ([`RENAMED_IDS`]); other ids
/// as they are.
pub fn renamed_id(id: &str) -> &str {
    RENAMED_IDS
        .iter()
        .find(|(old, _)| *old == id)
        .map_or(id, |(_, new)| new)
}

/// Every string of a data file that is a renamed id ([`RENAMED_IDS`]) set to
/// the new one, in place; whether any was.
pub fn renamed_ids(v: &mut Value) -> bool {
    match v {
        Value::String(s) => match RENAMED_IDS.iter().find(|(old, _)| s == old) {
            Some((_, new)) => {
                *s = (*new).to_owned();
                true
            }
            None => false,
        },
        Value::Array(a) => a.iter_mut().fold(false, |c, x| renamed_ids(x) | c),
        Value::Object(o) => o.values_mut().fold(false, |c, x| renamed_ids(x) | c),
        _ => false,
    }
}

/// Every string of a model or block state file that is a renamed id's block or
/// item model or texture (`minecraft:block/chain`, `item/chain`) set to the
/// new one's, in place; whether any was. 26.3 has only `iron_chain`'s.
pub fn renamed_assets(v: &mut Value) -> bool {
    match v {
        Value::String(s) => {
            let path = s.strip_prefix("minecraft:").unwrap_or(s);
            let renamed = RENAMED_IDS.iter().find_map(|(old, new)| {
                let (old, new) = (
                    old.strip_prefix("minecraft:")?,
                    new.strip_prefix("minecraft:")?,
                );
                ["block/", "item/"].iter().find_map(|kind| {
                    (path.strip_prefix(kind)? == old).then(|| format!("minecraft:{kind}{new}"))
                })
            });
            renamed.map(|new| *s = new).is_some()
        }
        Value::Array(a) => a.iter_mut().fold(false, |c, x| renamed_assets(x) | c),
        Value::Object(o) => {
            // 1.21.1's `template_farmland` (`dirt`, `top`) is 26.3's indented cube, its dirt the side and bottom.
            let farmland = o.get("parent").and_then(Value::as_str).is_some_and(|p| {
                p.strip_prefix("minecraft:").unwrap_or(p) == "block/template_farmland"
            });
            if farmland {
                o.insert(
                    "parent".into(),
                    json!("minecraft:block/template_cube_bottom_top_indented"),
                );
                if let Some(t) = o.get_mut("textures").and_then(Value::as_object_mut)
                    && let Some(dirt) = t.get("dirt").cloned()
                {
                    t.entry("side").or_insert(dirt.clone());
                    t.entry("bottom").or_insert(dirt);
                }
            }
            // A block state variant: 1.21.1's Gson read `"true"` and `"90"`, 26.3's codec does not.
            let mut typed = false;
            if o.contains_key("model") {
                for (key, v) in o.iter_mut() {
                    let new = match (key.as_str(), v.as_str()) {
                        ("uvlock", Some(s)) => s.parse::<bool>().ok().map(Value::from),
                        ("x" | "y" | "weight", Some(s)) => s.parse::<i64>().ok().map(Value::from),
                        _ => None,
                    };
                    typed |= new.map(|new| *v = new).is_some();
                }
            }
            o.values_mut()
                .fold(farmland | typed, |c, x| renamed_assets(x) | c)
        }
        _ => false,
    }
}

/// The fields of 1.21.1's triggers that hold a context-aware predicate (a
/// list of loot conditions, or an entity predicate), `victims` a list of them.
const CONTEXT_FIELDS: [&str; 12] = [
    "player",
    "entity",
    "source",
    "lightning",
    "bystander",
    "zombie",
    "villager",
    "parent",
    "partner",
    "child",
    "projectile",
    "cause",
];

/// A 1.21.1 advancement in 26.3's shape, in place: an `enter_block`
/// criterion names its block as `blocks`, which 26.3 reads as a block list.
/// 26.3 skips the old `block` field, so the criterion matched any block the
/// player entered (Regions Unexplored's "Downer" on the first dive). Every
/// context-aware predicate is one loot condition ([`context_predicate`]):
/// 26.3 refuses the old forms, and with them the whole advancement load.
/// Renamed ids are 26.3's, as in loot tables ([`renamed_ids`]).
pub fn upgrade_advancement(v: &mut Value) -> bool {
    let before = v.clone();
    renamed_ids(v);
    let criteria = v.get_mut("criteria").and_then(Value::as_object_mut);
    for c in criteria.into_iter().flat_map(|o| o.values_mut()) {
        let trigger = c.get("trigger").and_then(Value::as_str);
        let enter_block = matches!(trigger, Some("minecraft:enter_block" | "enter_block"));
        let Some(conditions) = c.get_mut("conditions").and_then(Value::as_object_mut) else {
            continue;
        };
        if enter_block
            && !conditions.contains_key("blocks")
            && let Some(block) = conditions.remove("block")
        {
            conditions.insert("blocks".into(), block);
        }
        for (key, field) in conditions.iter_mut() {
            if key == "victims"
                && let Value::Array(victims) = field
            {
                victims.iter_mut().for_each(context_predicate);
            } else if CONTEXT_FIELDS.contains(&key.as_str()) || condition_list(field) {
                context_predicate(field);
            }
        }
    }
    *v != before
}

/// A list of 1.21.1 loot conditions (each keyed by `condition`), as a
/// trigger's own fields hold them (`location` of `placed_block`).
fn condition_list(v: &Value) -> bool {
    v.as_array()
        .is_some_and(|l| !l.is_empty() && l.iter().all(|c| c.get("condition").is_some()))
}

/// A 1.21.1 context-aware predicate as 26.3 reads it, one loot condition.
/// 1.21.1 took a list of conditions, all of which must hold
/// ([`upgrade_predicate`]), or an entity predicate on the entity itself,
/// which is the entity's `minecraft:entity_properties` condition. A 1.21.1
/// condition is keyed by `condition`, so an object without it, and without
/// a condition's `predicate` or `terms`, is such an entity predicate.
fn context_predicate(p: &mut Value) {
    match p {
        Value::Array(_) => upgrade_predicate(p),
        Value::Object(o) if o.contains_key("condition") => upgrade_condition(p),
        Value::Object(o)
            if !["predicate", "term", "terms"]
                .iter()
                .any(|k| o.contains_key(*k))
                && !o
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(loot_condition) =>
        {
            let mut entity = std::mem::take(p);
            upgrade_entity_predicate(&mut entity);
            *p = json!({"type": "minecraft:entity_properties", "entity": "this",
                "predicate": entity});
        }
        _ => {}
    }
}

/// A damage type's enum fields, vanilla's values (`DeathMessageType`,
/// `DamageEffects`), and the default of each.
const DAMAGE_ENUMS: [(&str, &[&str]); 2] = [
    (
        "death_message_type",
        &["default", "fall_variants", "intentional_game_design"],
    ),
    (
        "effects",
        &[
            "hurt", "thorns", "drowning", "burning", "poking", "freezing",
        ],
    ),
];

/// A damage type's death message type and effects set to vanilla's default
/// (the first value) when a mod added its own to NeoForge's enum in Java
/// (Productive Metalworks' `productivemetalworks:foundry`, the Twilight
/// Forest's `twilightforest:pinch`): 26.3 refuses the damage type, which stops
/// the world. The `<field> <value>` pairs set, in place.
pub(super) fn java_damage_values(damage: &mut Value) -> Vec<String> {
    let mut defaulted = Vec::new();
    for (field, values) in DAMAGE_ENUMS {
        if let Some(Value::String(v)) = damage.get_mut(field)
            && !values.contains(&v.as_str())
        {
            defaulted.push(format!("{field} {v}"));
            *v = values[0].to_owned();
        }
    }
    defaulted
}

/// 26.3's loot condition types, and those 1.21.1 had that 26.3 renamed: a bare object with
/// one of these as its `type` is already a condition, not an entity predicate whose `type`
/// is an entity type (`{"type": "minecraft:wolf"}`).
const LOOT_CONDITIONS: [&str; 23] = [
    "all_of",
    "any_of",
    "damage_source_properties",
    "enchantment_active_check",
    "entity_properties",
    "entity_scores",
    "environment_attribute_check",
    "float_value_check",
    "int_value_check",
    "inverted",
    "killed_by_player",
    "location_check",
    "match_block",
    "match_tool",
    "random_chance",
    "random_chance_with_enchanted_bonus",
    "survives_explosion",
    "table_bonus",
    "time_check",
    "weather_check",
    "block_state_property",
    "value_check",
    "reference",
];

/// Whether `kind` is a vanilla loot condition type ([`LOOT_CONDITIONS`]).
fn loot_condition(kind: &str) -> bool {
    LOOT_CONDITIONS.contains(&kind.strip_prefix("minecraft:").unwrap_or(kind))
}

/// A 1.21.1 loot table in 26.3's shape, in place: `conditions` lists become
/// one `condition` (`all_of` for several), `functions` become `modifier`,
/// and conditions and functions name their kind in `type`. A tool match on
/// silk touch alone, or on shears alone, becomes 26.3's
/// `minecraft:tool/can_silk_touch` or `minecraft:tool/can_shear`. A tag
/// entry's `name` becomes `items`. Number providers written as a bare
/// `{min, max}` get their `type` ([`type_number`]).
pub fn upgrade_loot(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(upgrade_loot),
        Value::Object(o) => {
            // 1.21.1 built in the empty table (`BuiltInLootTables.EMPTY`); 26.3
            // binds a nested table's name to a loaded table and has no
            // `minecraft:empty`, so the whole loot table load stops on it.
            if o.get("type").and_then(Value::as_str) == Some("minecraft:loot_table")
                && o.get("value").and_then(Value::as_str) == Some("minecraft:empty")
            {
                o.remove("value");
                o.insert("type".to_owned(), json!("minecraft:empty"));
            }
            if let Some(Value::Array(pools)) = o.get_mut("pools") {
                for pool in pools {
                    for key in ["rolls", "bonus_rolls"] {
                        if let Some(n) = pool.get_mut(key) {
                            type_number(n);
                        }
                    }
                    upgrade_tag_entries(pool.get_mut("entries"));
                }
            }
            if let Some(Value::Array(mut list)) = o.remove("conditions") {
                list.iter_mut().for_each(upgrade_condition);
                let one = match <[Value; 1]>::try_from(list) {
                    Ok([c]) => c,
                    Err(list) => json!({"type": "minecraft:all_of", "terms": list}),
                };
                o.insert("condition".to_owned(), one);
            }
            if let Some(Value::Array(mut list)) = o.remove("functions") {
                list.iter_mut().for_each(upgrade_function);
                o.insert("modifier".to_owned(), Value::Array(list));
            }
            // `condition` and `modifier` are not walked again. The others hold item data
            // (`set_components`, `set_custom_data`, `filtered`), where custom data may look
            // like loot.
            for (k, x) in o.iter_mut() {
                if !matches!(
                    k.as_str(),
                    "condition" | "modifier" | "components" | "tag" | "item_filter"
                ) {
                    upgrade_loot(x);
                }
            }
        }
        _ => {}
    }
}

/// The tag entries of one list of loot entries and of its composite entries' `children`, in
/// 26.3's shape: 1.21.1's TagEntry named its tag in `name`, 26.3 requires `items`, with a `#`.
/// Only called on entry lists: custom data may hold an object that looks like a tag entry.
fn upgrade_tag_entries(entries: Option<&mut Value>) {
    for entry in entries
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
    {
        if matches!(
            entry.get("type").and_then(Value::as_str),
            Some("minecraft:tag" | "tag")
        ) && let Some(Value::String(tag)) = entry.remove("name")
        {
            entry
                .entry("items")
                .or_insert_with(|| json!(format!("#{tag}")));
        }
        upgrade_tag_entries(entry.get_mut("children"));
    }
}

/// One 1.21.1 loot function in 26.3's shape. 26.3 has no `minecraft:reference`: a
/// function naming an item modifier file is that file's id (one with its own
/// conditions has no such form, and stays). A `minecraft:sequence` keeps its steps in
/// `functions`, where every other list of functions is a `modifier`.
fn upgrade_function(f: &mut Value) {
    rename_kind(f, "function");
    let kind = f["type"].as_str().unwrap_or_default();
    match kind.strip_prefix("minecraft:").unwrap_or(kind) {
        "reference" if f.get("conditions").is_none() => {
            if let Some(name) = f.get("name").filter(|n| n.is_string()) {
                *f = name.clone();
                return;
            }
        }
        "set_contents" => upgrade_tag_entries(f.get_mut("entries")),
        "sequence" => {
            if let Some(Value::Array(mut steps)) =
                f.as_object_mut().and_then(|o| o.remove("functions"))
            {
                steps.iter_mut().for_each(upgrade_function);
                upgrade_loot(f);
                f["functions"] = Value::Array(steps);
                return;
            }
        }
        _ => {}
    }
    type_function_numbers(f);
    upgrade_loot(f);
}

/// A number provider in 26.3's shape, in place. 1.21.1 read a `{min, max}`
/// with no `type` as a uniform one (NumberProviders.CODEC's fallback to
/// UniformGenerator); 26.3 dispatches on `type` alone and refuses the table.
/// Bounds nested in a uniform or binomial one get theirs too.
fn type_number(v: &mut Value) {
    let Some(o) = v.as_object_mut() else {
        return;
    };
    if !o.contains_key("type") && o.contains_key("min") && o.contains_key("max") {
        o.insert("type".to_owned(), json!("minecraft:uniform"));
    }
    let kind = o.get("type").and_then(Value::as_str).unwrap_or_default();
    let bounds: &[&str] = match kind.strip_prefix("minecraft:").unwrap_or(kind) {
        "uniform" => &["min", "max"],
        "binomial" => &["n", "p"],
        _ => &[],
    };
    for key in bounds {
        if let Some(b) = o.get_mut(*key) {
            type_number(b);
        }
    }
}

/// The number providers of one loot function ([`type_number`]): the fields
/// its 1.21.1 codec reads with NumberProviders.CODEC. Range bounds such as
/// `limit_count`'s are providers too, the range itself is not.
fn type_function_numbers(f: &mut Value) {
    let kind = f["type"].as_str().unwrap_or_default().to_owned();
    let Some(f) = f.as_object_mut() else {
        return;
    };
    let mut each = |list: &str, key: &str| {
        for x in f
            .get_mut(list)
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if let Some(n) = x.get_mut(key) {
                type_number(n);
            }
        }
    };
    match kind.strip_prefix("minecraft:").unwrap_or(&kind) {
        "set_stew_effect" => each("effects", "duration"),
        "set_attributes" => each("modifiers", "amount"),
        "set_enchantments" => {
            for level in f
                .get_mut("enchantments")
                .and_then(Value::as_object_mut)
                .into_iter()
                .flatten()
            {
                type_number(level.1);
            }
        }
        "limit_count" => {
            if let Some(limit) = f.get_mut("limit") {
                for key in ["min", "max"] {
                    if let Some(n) = limit.get_mut(key) {
                        type_number(n);
                    }
                }
            }
        }
        k => {
            let key = match k {
                "set_count" | "enchanted_count_increase" => "count",
                "set_damage" => "damage",
                "enchant_with_levels" => "levels",
                "set_ominous_bottle_amplifier" => "amplifier",
                _ => return,
            };
            if let Some(n) = f.get_mut(key) {
                type_number(n);
            }
        }
    }
}

/// `{"<key>": kind, ...}` as `{"type": kind, ...}`.
fn rename_kind(v: &mut Value, key: &str) {
    if let Some(o) = v.as_object_mut()
        && !o.contains_key("type")
        && let Some(kind) = o.remove(key)
    {
        o.insert("type".to_owned(), kind);
    }
}

/// A 1.21.1 predicate file (`data/<ns>/predicate/`) in 26.3's shape: its
/// condition as in a loot table ([`upgrade_condition`]), and a list of
/// conditions, which 1.21.1 read as all of them, one `minecraft:all_of`.
pub fn upgrade_predicate(v: &mut Value) {
    if let Value::Array(list) = v {
        let mut list = std::mem::take(list);
        list.iter_mut().for_each(upgrade_condition);
        *v = match <[Value; 1]>::try_from(list) {
            Ok([c]) => c,
            Err(list) => json!({"type": "minecraft:all_of", "terms": list}),
        };
    } else {
        upgrade_condition(v);
    }
}

/// One 1.21.1 loot condition in 26.3's shape. Its kind is namespaced, as
/// vanilla reads a bare `entity_properties`. 26.3 has no
/// `minecraft:reference`: a condition naming a predicate file is that file's
/// id.
fn upgrade_condition(c: &mut Value) {
    rename_kind(c, "condition");
    if let Some(Value::String(kind)) = c.get_mut("type")
        && !kind.contains(':')
    {
        *kind = format!("minecraft:{kind}");
    }
    if c["type"] == "minecraft:reference"
        && let Some(name) = c.get("name").filter(|n| n.is_string())
    {
        *c = name.clone();
        return;
    }
    // 26.3 folded LootItemBlockStatePropertyCondition into `match_block`, a block predicate.
    if c["type"] == "minecraft:block_state_property"
        && let Some(o) = c.as_object_mut()
    {
        o.insert("type".to_owned(), json!("minecraft:match_block"));
        for (old, new) in [("block", "blocks"), ("properties", "state")] {
            if let Some(v) = o.remove(old) {
                o.insert(new.to_owned(), v);
            }
        }
    }
    if let Some(term) = c.get_mut("term") {
        upgrade_condition(term);
    }
    if let Some(Value::Array(terms)) = c.get_mut("terms") {
        terms.iter_mut().for_each(upgrade_condition);
    }
    if c["type"] == "minecraft:match_tool"
        && let Some(named) = named_tool_condition(&c["predicate"])
    {
        *c = json!(named);
    }
    match c["type"].as_str() {
        Some("minecraft:entity_properties") => {
            if let Some(p) = c.get_mut("predicate") {
                upgrade_entity_predicate(p);
            }
        }
        Some("minecraft:damage_source_properties") => {
            for key in ["direct_entity", "source_entity"] {
                if let Some(p) = c["predicate"].get_mut(key) {
                    upgrade_entity_predicate(p);
                }
            }
        }
        _ => {}
    }
}

/// The fields of a 1.21 entity predicate that are, in 26.3, sub-predicates
/// keyed by their registry name (`minecraft:<field>`), as 26.3's own data
/// writes them (`"minecraft:flags": {"is_on_fire": true}`).
const ENTITY_FIELDS: [&str; 15] = [
    "distance",
    "movement",
    "location",
    "stepping_on",
    "movement_affected_by",
    "effects",
    "nbt",
    "flags",
    "equipment",
    "periodic_tick",
    "team",
    "slots",
    "components",
    "predicates",
    "type_specific",
];

/// Entity predicates nested in an entity predicate (1.21 field names).
const ENTITY_NESTED: [&str; 3] = ["vehicle", "passenger", "targeted_entity"];

/// Kinds of 1.21's `type_specific` whose `variant` 26.3 matches as a component
/// (`"minecraft:components": {"minecraft:cat/variant": ...}`).
const VARIANT_KINDS: [&str; 14] = [
    "axolotl",
    "cat",
    "chicken",
    "cow",
    "fox",
    "frog",
    "horse",
    "llama",
    "mooshroom",
    "painting",
    "parrot",
    "pig",
    "rabbit",
    "wolf",
];

/// A 1.21 entity predicate in 26.3's shape, in place: `type` is
/// `minecraft:entity_type`, every other field `minecraft:<field>`, `vehicle`,
/// `passenger` and `targeted_entity` recursively; `type_specific {"type": k,
/// ...}` is `minecraft:type_specific/<k>` (`slime` is `cube_mob`), a variant
/// kind's `variant` and a sheep's `color` go to `minecraft:components`. The
/// game's loot code reads only these keys, so an old-shaped predicate never
/// matched. A predicate already in 26.3's shape stays as it is.
fn upgrade_entity_predicate(p: &mut Value) {
    let Some(o) = p.as_object_mut() else {
        return;
    };
    let key = |f: &str| format!("minecraft:{f}");
    if let Some(t) = o.remove("type") {
        o.insert(key("entity_type"), t);
    }
    for f in ENTITY_NESTED {
        if let Some(mut inner) = o.remove(f) {
            upgrade_entity_predicate(&mut inner);
            o.insert(key(f), inner);
        }
    }
    for f in ENTITY_FIELDS {
        if let Some(v) = o.remove(f) {
            o.insert(key(f), v);
        }
    }
    let Some(Value::Object(mut ts)) = o.remove("minecraft:type_specific") else {
        return;
    };
    let kind = ts.remove("type");
    let kind = kind.as_ref().and_then(Value::as_str).unwrap_or("any");
    let kind = match kind.trim_start_matches("minecraft:") {
        "slime" => "cube_mob",
        k => k,
    };
    let component = match kind {
        k if VARIANT_KINDS.contains(&k) => {
            ts.remove("variant").map(|v| (format!("{k}/variant"), v))
        }
        "sheep" => ts.remove("color").map(|v| ("sheep/color".to_owned(), v)),
        _ => None,
    };
    if let Some((name, v)) = component {
        let components = o.entry(key("components")).or_insert_with(|| json!({}));
        if let Some(c) = components.as_object_mut() {
            c.insert(key(&name), v);
        }
    }
    // A player's `looking_at`, a lightning bolt's `entity_struck`.
    for f in ["looking_at", "entity_struck"] {
        if let Some(v) = ts.get_mut(f) {
            upgrade_entity_predicate(v);
        }
    }
    // A variant kind with nothing else to match is the component alone.
    if !ts.is_empty() || !(kind == "any" || VARIANT_KINDS.contains(&kind)) {
        o.insert(key(&format!("type_specific/{kind}")), Value::Object(ts));
    }
}

/// 26.3's named tool conditions for the 1.21.1 predicates they replace.
fn named_tool_condition(predicate: &Value) -> Option<&'static str> {
    let keys: Vec<&str> = predicate.as_object()?.keys().map(String::as_str).collect();
    match keys.as_slice() {
        ["predicates"] => {
            let list = predicate["predicates"]["minecraft:enchantments"].as_array()?;
            let [e] = list.as_slice() else {
                return None;
            };
            let silk = e["enchantments"] == "minecraft:silk_touch"
                && e["levels"]["min"].as_u64().unwrap_or(1) <= 1
                && e["levels"].get("max").is_none()
                && predicate["predicates"].as_object()?.len() == 1;
            silk.then_some("minecraft:tool/can_silk_touch")
        }
        ["items"] => {
            let items = &predicate["items"];
            let shears = items == "minecraft:shears" || *items == json!(["minecraft:shears"]);
            shears.then_some("minecraft:tool/can_shear")
        }
        _ => None,
    }
}
