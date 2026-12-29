//! Step 4, carry-over: a jar's `assets/` and `data/` into a folder content
//! mod (API 0.2) for local use. Files are copied, never code; recipes are
//! upgraded from 1.21.1 to 26.3, item models get their `items/` client
//! definitions, and each blockstate gets a vanilla template guessed from its
//! properties until the oracle's facts replace the guess.
use crate::{jar::JarInfo, oracle::Facts};
use horizon_mod_package::dependencies::parse_version;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// What `check` and the report say of a jar made for 1.20 or older that is not carried.
pub const OLD_LAYOUT: &str =
    "Made for Minecraft 1.20 or older: Horizon ports mods made for 1.21 and later.";

/// The data folders 1.21 renamed to the singular, before and after: the tag folders in
/// 24w19a, the others in 24w21a (pack format 45).
const RENAMED_IN_1_21: [(&str, &str); 13] = [
    ("recipes", "recipe"),
    ("loot_tables", "loot_table"),
    ("structures", "structure"),
    ("advancements", "advancement"),
    ("predicates", "predicate"),
    ("item_modifiers", "item_modifier"),
    ("functions", "function"),
    ("tags/blocks", "tags/block"),
    ("tags/items", "tags/item"),
    ("tags/entity_types", "tags/entity_type"),
    ("tags/fluids", "tags/fluid"),
    ("tags/game_events", "tags/game_event"),
    ("tags/functions", "tags/function"),
];

/// Data files mostly in folders named as before 1.21 (`recipes/`, `loot_tables/`,
/// `tags/blocks/`, `structures/`...): the game doesn't read them, so the carry moves them
/// to 1.21's names ([`renamed_in_1_21`]). Some 1.21 jars keep a stale plural folder beside the new one, and some
/// 1.20 jars hold a tag folder or two in the singular, so the larger share decides.
pub fn old_layout(names: &[String]) -> bool {
    let (mut old, mut new) = (0usize, 0usize);
    for n in names {
        let p: Vec<&str> = n.split('/').collect();
        // Files only: a folder entry (`data/m/recipes/`) is no vote.
        if p.len() < 4 || p[0] != "data" || n.ends_with('/') {
            continue;
        }
        let folder = if p[2] == "tags" && p.len() > 4 {
            format!("tags/{}", p[3])
        } else {
            p[2].to_owned()
        };
        old += usize::from(RENAMED_IN_1_21.iter().any(|(before, _)| *before == folder));
        new += usize::from(RENAMED_IN_1_21.iter().any(|(_, after)| *after == folder));
    }
    old > new
}

/// The 1.21 name of a data file in a folder 1.21 renamed (`data/m/recipes/a.json` is
/// `data/m/recipe/a.json`, `data/c/tags/items/a.json` is `data/c/tags/item/a.json`);
/// `None` for any other entry.
pub fn renamed_in_1_21(name: &str) -> Option<String> {
    let (ns, rest) = name.strip_prefix("data/")?.split_once('/')?;
    RENAMED_IN_1_21.iter().find_map(|(before, after)| {
        let file = rest.strip_prefix(before)?.strip_prefix('/')?;
        (!file.is_empty() && !file.ends_with('/')).then(|| format!("data/{ns}/{after}/{file}"))
    })
}

/// A recipe result naming its item as `item`, as before 1.20.5; 26.3 reads only `id`
/// (or a bare id) and skips the recipe.
fn result_before_1_20_5(recipe: &Value) -> bool {
    let r = &recipe["result"];
    r.get("item").is_some() && r.get("id").is_none()
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    /// Made for 1.20 or older ([`old_layout`]): its data files were carried under 1.21's
    /// folder names, their JSON as it was.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub old_layout: bool,
    /// Data files moved from a folder 1.21 renamed to its new name ([`renamed_in_1_21`]).
    #[serde(skip_serializing_if = "is_zero")]
    pub folders_renamed: usize,
    pub copied: usize,
    /// Namespaces besides the folder mod's id ([`folder_id`]) its content owns: a hyphenated
    /// mod id first, then [`extra_namespaces`]; listed in the manifest's `namespaces`.
    pub namespaces: Vec<String>,
    /// Files outside what a content mod may hold (other namespaces, vanilla
    /// data other than tags), kept in `outside/` for review.
    pub outside: Vec<String>,
    /// Recipes the mod keeps in another namespace, carried under its own id
    /// ([`own_recipe_path`]): the original file and the new one.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub recipes_moved: BTreeMap<String, String>,
    /// Files of the mod's own content the game would refuse, kept in
    /// `outside/` too, with why: a path vanilla does not read (upper case),
    /// JSON that does not parse, a carver of a type written in Java.
    pub unreadable: BTreeMap<String, String>,
    pub recipes_upgraded: usize,
    pub loot_tables_upgraded: usize,
    /// Global loot modifiers whose `conditions` list became one `condition`.
    pub loot_modifiers_upgraded: usize,
    /// Advancements whose criteria were rewritten ([`upgrade_advancement`]).
    pub advancements_upgraded: usize,
    /// Damage types' death message types and effects that are not vanilla's
    /// (a mod's own, added to NeoForge's enum in Java, or a misspelt one),
    /// set to vanilla's default ([`java_damage_values`]): how often each
    /// `<field> <original value>` was replaced.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub damage_types_defaulted: BTreeMap<String, usize>,
    /// Predicate files rewritten in 26.3's shape ([`upgrade_predicate`]).
    pub predicates_upgraded: usize,
    /// Blocks whose jar has no loot table but drop themselves in the oracle:
    /// the mod registers that table in code, and carry-over writes it.
    pub loot_tables_added: usize,
    /// Worldgen and structure files (`data/<id>/worldgen/`, `structure/`).
    pub worldgen: usize,
    /// Recipes left as they were: custom types, NeoForge conditions, results before 1.20.5.
    pub recipes_kept: Vec<String>,
    /// Of those, the recipes whose result names its item as `item` ([`result_before_1_20_5`]).
    #[serde(skip_serializing_if = "is_zero")]
    pub recipes_old_result: usize,
    /// Recipes whose result is one of the mod's own items that isn't declared (its block was
    /// left out), or that name one of the mod's own data components, moved to `outside/`:
    /// vanilla refuses a recipe for an unknown item or component, and the game would craft air.
    pub recipes_unregistered: Vec<String>,
    /// Loot tables naming one of the mod's own items that isn't declared, or one of its own
    /// tables that isn't carried, moved to `outside/`: vanilla refuses the registry for one
    /// unknown item or unbound table, and no world opens.
    pub loot_tables_unregistered: Vec<String>,
    /// Recipes whose NeoForge conditions don't pass (the oracle didn't load them), in `outside/`.
    pub recipes_off: Vec<String>,
    pub item_definitions_added: usize,
    /// Templates and properties came from the NeoForge oracle's facts, not
    /// from guesses.
    pub oracle: bool,
    /// Declared blocks and their templates.
    pub blocks: BTreeMap<String, String>,
    /// What a declared block's template does not reproduce (oracle only).
    pub differences: BTreeMap<String, Vec<String>>,
    /// Blocks left out, and why.
    pub blocks_unknown: BTreeMap<String, String>,
    pub items: usize,
    /// Items carried without their timed action, with the rejected operation.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub unsupported_item_use: BTreeMap<String, String>,
    /// Equipment assets written from 1.21.1 armour materials.
    pub equipment: usize,
    /// Items left out, and why (oracle only).
    pub items_unknown: BTreeMap<String, String>,
    /// Convention (`c:`) tags the recipes use, filled in from the oracle.
    pub convention_tags: usize,
    /// Structure, placement and pool element types rewritten as vanilla's,
    /// and those left as they are.
    pub worldgen_types: crate::worldgen::Upgrade,
    /// The loader's convention biome tags the structures and biome modifiers
    /// name, carried.
    pub convention_biome_tags: usize,
    /// The loader's convention item tags the recipes name, carried or merged into the mod's.
    pub convention_item_tags: usize,
    /// Machine declarations written from the mod's own processing recipes.
    #[serde(skip_serializing_if = "is_zero")]
    pub machines: usize,
    /// Processing recipes they hold.
    #[serde(skip_serializing_if = "is_zero")]
    pub machine_recipes: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// The pack around a mod being carried.
pub struct Pack<'a> {
    /// The mods ported along, for the conditions of worldgen modifiers.
    pub loaded: &'a dyn Fn(&str) -> bool,
    /// Every mod of the pack by id, ported or not: their namespaces are theirs.
    pub mods: &'a dyn Fn(&str) -> bool,
}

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
fn parts(o: &serde_json::Map<String, Value>) -> &'static [&'static str] {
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
fn java_damage_values(damage: &mut Value) -> Vec<String> {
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
pub(crate) fn upgrade_entity_predicate(p: &mut Value) {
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

/// A jar entry's root (`assets` or `data`), namespace and the rest, for
/// the files a content mod may carry.
fn split(name: &str) -> Option<(&str, &str, &str)> {
    let mut parts = name.splitn(3, '/');
    let (root, ns, rest) = (parts.next()?, parts.next()?, parts.next()?);
    let carried = (root == "assets" || root == "data") && !rest.is_empty() && !name.ends_with('/');
    carried.then_some((root, ns, rest))
}

/// Additions to vanilla and convention tags, which every mod may hold.
fn shared_tag(root: &str, ns: &str, rest: &str) -> bool {
    root == "data" && (ns == "minecraft" || ns == "c") && rest.starts_with("tags/")
}

/// Sources a mod adds to vanilla's atlases, which the game appends to vanilla's as a reload does.
fn shared_atlas(root: &str, ns: &str, rest: &str) -> bool {
    root == "assets" && ns == "minecraft" && rest.starts_with("atlases/") && rest.ends_with(".json")
}

/// Where a jar entry goes: `Some(true)` inside the content mod (its own
/// namespaces, additions to vanilla and convention tags and to vanilla's
/// atlases), `Some(false)` to `outside/`, `None` not carried (code, metadata).
fn place(name: &str, owned: &[&str]) -> Option<bool> {
    let (root, ns, rest) = split(name)?;
    Some(owned.contains(&ns) || shared_tag(root, ns, rest) || shared_atlas(root, ns, rest))
}

/// Namespaces no carried mod claims: vanilla's, the convention tags', the
/// game's own and the loaders'.
const NOT_CLAIMED: [&str; 6] = ["minecraft", "c", "horizon", "forge", "neoforge", "fabric"];

/// The namespaces besides `id` a mod's content owns. Some mods ship their
/// files under other names than their id (Towns and Towers, `t_and_t`,
/// under `kaisyn` and `towns_and_towers`); others ship files for mods they
/// support (`wares`, `morevillagers`) or configure (`cristellib`). A
/// namespace is the mod's when its own files (its id's, its tag additions
/// and the namespaces already claimed) name ids in it, and no mod of the
/// pack (`pack_mod`) has it as its id.
fn extra_namespaces(
    zip: &mut crate::zip_intake::Archive<fs::File>,
    id: &str,
    pack_mod: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut candidates = BTreeSet::new();
    for name in zip.file_names().filter_map(Result::ok) {
        // Tags alone (Farmer's Delight's `create:brittle`) add to another mod's tags: no claim,
        // or two such mods would clash over a namespace neither owns.
        if let Some((root, ns, rest)) = split(&name)
            && ns != id
            && !(root == "data" && rest.starts_with("tags/"))
            && !NOT_CLAIMED.contains(&ns)
            && !pack_mod(ns)
        {
            candidates.insert(ns.to_owned());
        }
    }
    if candidates.is_empty() {
        return Vec::new();
    }
    // The JSON files that could be the mod's, by namespace ("" for tag additions).
    let mut texts: Vec<(String, Vec<u8>)> = Vec::new();
    let mut budget = crate::entry::Budget::archive();
    for i in 0..zip.len() {
        let Ok(mut entry) = zip.by_index(i) else {
            continue;
        };
        let Ok(name) = entry.name().map(|n| n.into_owned()) else {
            continue;
        };
        let Some((root, ns, rest)) = split(&name) else {
            continue;
        };
        let ns = match () {
            _ if shared_tag(root, ns, rest) => String::new(),
            _ if ns == id || candidates.contains(ns) => ns.to_owned(),
            _ => continue,
        };
        if !name.ends_with(".json") {
            continue;
        }
        let declared = entry.size();
        // Too large or past the jar's ceiling: left out, as an unreadable file is.
        if let Ok(bytes) = budget.read(&mut entry, declared, crate::entry::MAX_TEXT) {
            texts.push((ns, bytes));
        }
    }
    let mut owned: BTreeSet<String> = [String::new(), id.to_owned()].into();
    let mut claimed = Vec::new();
    loop {
        let named = candidates.iter().find(|ns| {
            let (id, tag) = (format!("\"{ns}:"), format!("\"#{ns}:"));
            texts.iter().any(|(owner, text)| {
                owned.contains(owner)
                    && (contains(text, id.as_bytes()) || contains(text, tag.as_bytes()))
            })
        });
        let Some(ns) = named.cloned() else {
            break;
        };
        candidates.remove(&ns);
        owned.insert(ns.clone());
        claimed.push(ns);
    }
    claimed.sort();
    claimed
}

/// The namespaces besides `id` the mod in `jar` would own ([`extra_namespaces`]), for the
/// pack to find the ones several mods claim.
pub fn namespaces_claimed(
    jar: &Path,
    id: &str,
    pack_mod: &dyn Fn(&str) -> bool,
) -> Result<Vec<String>, String> {
    let file = fs::File::open(jar).map_err(|e| format!("{}: {e}", jar.display()))?;
    let mut zip = crate::zip_intake::open(file).map_err(|e| format!("{}: {e}", jar.display()))?;
    Ok(extra_namespaces(&mut zip, id, pack_mod))
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Why the game would refuse a file of the mod's own content, if it would.
/// Vanilla skips such files one by one (an invalid resource path, a data
/// file that does not parse); Horizon's content loader refuses the whole
/// set, so they stay out of the carry.
fn unreadable(name: &str, bytes: &mut Vec<u8>) -> Option<String> {
    if let Err(e) = horizon_mod_package::content::check_path(name) {
        return Some(e);
    }
    // A mod's helper script among its assets (a `#!` shell script that
    // generated its textures) would have the game refuse the whole mod.
    if let Err(e) = horizon_mod_package::content::check_bytes(name, bytes) {
        return Some(e);
    }
    if !(name.ends_with(".json") || name.ends_with(".mcmeta")) {
        return None;
    }
    // A byte-order mark: Horizon's JSON readers take the file without it.
    if bytes.starts_with(b"\xEF\xBB\xBF") {
        bytes.drain(..3);
    }
    let mut value: Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        // Minecraft reads data files with Gson's lenient reader, which skips
        // comments: YUNG's pools have them. The carry is plain JSON.
        Err(e) => match serde_json::from_slice::<Value>(&without_comments(bytes)) {
            Ok(v) => {
                *bytes = serde_json::to_vec_pretty(&v).expect("a parsed value serializes");
                v
            }
            Err(_) => return Some(format!("does not parse as JSON: {e}")),
        },
    };
    // A vanilla or convention tag that replaces is kept: the game honours it
    // as a data pack's, with a warning (docs/modding/src/how-to/content-mods.md). A tag of the mod's own
    // that replaces: no pack before it defines the tag, so it is the same tag
    // added to (Towns and Towers' biome tags).
    let shared_tag = name.starts_with("data/minecraft/tags/") || name.starts_with("data/c/tags/");
    let own_tag = !shared_tag && name.starts_with("data/") && name.contains("/tags/");
    if own_tag && let Some(o) = value.as_object_mut().filter(|o| o.contains_key("replace")) {
        o.remove("replace");
        *bytes = serde_json::to_vec_pretty(&value).expect("a parsed value serializes");
    }
    // A mod's biome modifier whose biomes no selector says exactly: worldgen is saved into
    // chunks, so a loose guess would stay in players' worlds.
    if name.starts_with("data/")
        && (name.contains("/neoforge/biome_modifier/") || name.contains("/forge/biome_modifier/"))
        && let Some(why) = crate::biome_modifiers::inexact(&value)
    {
        return Some(why);
    }
    // Vanilla refuses an advancement whose item predicates name a component or sub-predicate
    // nothing registered (a mod's own, from its Java); the game would match it on any item and
    // grant the advancement at once.
    if name.starts_with("data/")
        && name.contains("/advancement/")
        && let Some(key) = mod_item_predicate(&value["criteria"])
    {
        return Some(format!(
            "its criteria name {key}, an item component or predicate of the mod's Java"
        ));
    }
    // The same for a trigger only the mod's Java registers: the unknown name fails the
    // data load, and the world with it.
    if let Some(("data", _, rest)) = split(name)
        && rest.starts_with("advancement/")
        && let Some(trigger) = mod_trigger(&value["criteria"])
    {
        return Some(format!(
            "its criteria wait for {trigger}, a trigger of the mod's Java"
        ));
    }
    None
}

/// The first data component or item sub-predicate outside `minecraft:` that an item
/// predicate in `v` names (`"components"` or `"predicates"` keys).
fn mod_item_predicate(v: &Value) -> Option<String> {
    match v {
        Value::Object(o) => ["components", "predicates"]
            .iter()
            .filter_map(|key| o.get(*key)?.as_object())
            .flat_map(|m| m.keys())
            .find(|k| k.split_once(':').is_some_and(|(ns, _)| ns != "minecraft"))
            .cloned()
            .or_else(|| o.values().find_map(mod_item_predicate)),
        Value::Array(a) => a.iter().find_map(mod_item_predicate),
        _ => None,
    }
}

/// The first trigger outside `minecraft:` among an advancement's criteria.
fn mod_trigger(criteria: &Value) -> Option<&str> {
    let triggers = criteria.as_object()?.values();
    triggers
        .filter_map(|c| c["trigger"].as_str())
        .find(|t| t.split_once(':').is_some_and(|(ns, _)| ns != "minecraft"))
}

/// A data file's JSON as the carry reads it ([`unreadable`]): without a
/// byte-order mark, and without comments when it has them.
pub(crate) fn lenient_json(bytes: &[u8]) -> Option<Value> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    serde_json::from_slice(bytes)
        .or_else(|_| serde_json::from_slice(&without_comments(bytes)))
        .ok()
}

/// JSON text without the comments Gson's lenient reader skips: `//` and
/// `#` to the end of the line, and `/* ... */`, outside strings.
fn without_comments(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut string = false;
    while i < bytes.len() {
        let b = bytes[i];
        if string {
            out.push(b);
            if b == b'\\' {
                out.extend(bytes.get(i + 1));
                i += 1;
            } else if b == b'"' {
                string = false;
            }
            i += 1;
            continue;
        }
        match (b, bytes.get(i + 1)) {
            (b'"', _) => {
                string = true;
                out.push(b);
                i += 1;
            }
            (b'/', Some(b'/')) | (b'#', _) => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            (b'/', Some(b'*')) => {
                i += 2;
                while i < bytes.len() && !bytes[i..].starts_with(b"*/") {
                    i += 1;
                }
                i += 2;
                out.push(b' ');
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

/// Item models another item's overrides reach: looks, not items; models that only reach each other stay items.
fn variant_models(overrides: &BTreeMap<String, BTreeSet<String>>) -> BTreeSet<String> {
    let targets: BTreeSet<&String> = overrides.values().flatten().collect();
    let mut todo: Vec<&String> = overrides.keys().filter(|m| !targets.contains(m)).collect();
    let mut variants = BTreeSet::new();
    while let Some(m) = todo.pop() {
        for target in overrides.get(m).into_iter().flatten() {
            if variants.insert(target.clone()) {
                todo.push(target);
            }
        }
    }
    variants
}

/// The folder mod's id for a jar's mod id: its folder, log and settings key, `[a-z0-9_]{1,64}`.
/// Fabric ids may hold `-`, which is `_` here; the jar's assets and data keep their namespace,
/// a legal one (`[a-z0-9_.-]`), listed in the manifest's `namespaces`. None for another id.
pub fn folder_id(mod_id: &str) -> Option<String> {
    let ok = (1..=64).contains(&mod_id.len())
        && mod_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b));
    ok.then(|| mod_id.replace('-', "_"))
}

/// Carries `jar` over into `out/carry/`. With the oracle's `facts`, blocks
/// and items are the ones the mod registers, with the templates and numbers
/// the facts give; `allowed` says which vanilla blocks the game has;
/// `pack` which mods the pack holds and ports along.
pub fn carry(
    jar: &Path,
    info: &JarInfo,
    out: &Path,
    facts: Option<&Facts>,
    allowed: &dyn Fn(&str) -> bool,
    pack: &Pack,
    conventions: &crate::worldgen::LoaderTags,
) -> Result<Report, String> {
    let loaded = pack.loaded;
    let id = &info.mod_id;
    let Some(folder) = folder_id(id) else {
        return Err(format!(
            "mod id {id:?} is not [a-z0-9_-]{{1,64}}: rename it before carrying over"
        ));
    };
    let file = fs::File::open(jar).map_err(|e| format!("{}: {e}", jar.display()))?;
    let mut zip = crate::zip_intake::open(file).map_err(|e| format!("{}: {e}", jar.display()))?;
    // The previous harness verdict describes the content we are about to replace.
    let verdict = out.join("harness/result.json");
    if let Err(e) = fs::remove_file(&verdict)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(format!("{}: {e}", verdict.display()));
    }
    let (inside, outside) = (out.join("carry"), out.join("outside"));
    let _ = fs::remove_dir_all(&inside);
    let _ = fs::remove_dir_all(&outside);
    let mut report = Report::default();
    let names: Vec<String> = zip
        .file_names()
        .map(|name| name.map(|name| name.into_owned()))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", jar.display()))?;
    // A 1.20 jar's data goes under 1.21's folder names. A file the jar also holds under
    // the new name keeps it, and the plural copy stays where it was, unread as in a 1.21 jar.
    let old = old_layout(&names);
    report.old_layout = old;
    let present: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    let rename =
        |name: &str| renamed_in_1_21(name).filter(|new| old && !present.contains(new.as_str()));
    // Every file's name as it's carried, for a recipe that may not take another's place.
    let taken: BTreeSet<String> = names
        .iter()
        .map(|name| rename(name).unwrap_or_else(|| name.clone()))
        .collect();
    let mut blockstates: BTreeMap<String, Value> = BTreeMap::new();
    let mut item_models = BTreeSet::new();
    // Models another item model's `overrides` switch to (trim looks, a bow's pull): variants, not items.
    let mut model_overrides: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut convention = BTreeSet::new();
    let mut block_loot = BTreeSet::new();
    let mut biome_conventions = BTreeSet::new();
    // The convention item tags the mod's own item tags include (`#c:dusts/redstone` in its
    // `c:dusts`): they need the loader's as much as a recipe naming them does.
    let mut item_tag_conventions = BTreeSet::new();
    // Recipes of the mod's own types, by (zip entry, recipe file, json), for machine declarations.
    let mut machine_files: Vec<(String, String, Value)> = Vec::new();
    let set_tags = crate::worldgen::structure_set_tags(&mut zip);
    let piece_counts = crate::worldgen::piece_counts(&mut zip);
    let mut java_carvers = crate::worldgen::java_carvers(&mut zip);
    let mut processor_data = crate::processors::ProcessorData::read(&mut zip);
    processor_data.mark_loaded(loaded);
    report.namespaces = extra_namespaces(&mut zip, id, pack.mods);
    let owned: Vec<&str> = std::iter::once(id.as_str())
        .chain(report.namespaces.iter().map(String::as_str))
        .collect();
    // Another namespace's carver stays outside anyway, and its id (vanilla's
    // `minecraft:cave`) still names the game's own.
    java_carvers.retain(|c, _| c.split_once(':').is_some_and(|(ns, _)| owned.contains(&ns)));
    let mut budget = crate::entry::Budget::archive();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().map_err(|e| e.to_string())?.into_owned();
        let (name, renamed) = match rename(&name) {
            Some(new) => (new, true),
            None => (name, false),
        };
        let Some(keep) = place(&name, &owned) else {
            continue;
        };
        // `..` or an empty part escapes on every platform; `\` or `:` (a drive or
        // a separator) escapes on Windows.
        if name.split('/').any(|p| p == ".." || p.is_empty()) || name.contains(['\\', ':']) {
            continue;
        }
        report.folders_renamed += usize::from(renamed);
        let declared = entry.size();
        let mut bytes = budget
            .read(&mut entry, declared, crate::entry::MAX_FILE)
            .map_err(|e| format!("{name}: {e}"))?;
        let moved = if keep {
            None
        } else {
            own_recipe_path(&name, &bytes, &owned, &taken)
                .filter(|to| !report.recipes_moved.values().any(|other| other == to))
        };
        let unreadable = if keep {
            unreadable(&name, &mut bytes)
                .or_else(|| crate::worldgen::java_carver(&name, &java_carvers))
        } else {
            // The game reads it under its new name.
            moved.as_ref().and_then(|to| unreadable(to, &mut bytes))
        };
        let keep = keep || moved.is_some();
        let off = keep
            && (recipe_off(&name, &bytes, facts, loaded)
                || renamed && recipe_never_read(&name, facts));
        if off {
            report.recipes_off.push(name.clone());
        }
        let keep = keep && unreadable.is_none() && !off;
        // From here on the file is the mod's own, under its own name.
        let name = match moved.filter(|_| keep) {
            Some(to) => {
                report.recipes_moved.insert(name, to.clone());
                to
            }
            None => name,
        };
        if let Some(why) = unreadable {
            report.unreadable.insert(name.clone(), why);
        }
        let dest = if keep {
            report.copied += 1;
            // Carvers and configured features under 26.3's folder names: the
            // game reads a mod's worldgen there only.
            // A file the jar also holds under the new name keeps it, as for 1.21's folders.
            let renamed = crate::worldgen::renamed_in_26_3(&name)
                .filter(|new| !present.contains(new.as_str()));
            inside.join(renamed.unwrap_or_else(|| name.clone()))
        } else {
            report.outside.push(name.clone());
            outside.join(&name)
        };
        if keep {
            // The path in one of the mod's own namespaces; "" for tag additions.
            let (ns, rel) = match split(&name) {
                Some((_, ns, rest)) if owned.contains(&ns) => (ns, rest),
                _ => ("", ""),
            };
            // Blocks and items are declared under the mod id only.
            let own = ns == id;
            if name.starts_with("data/")
                && (rel.starts_with("worldgen/") || rel.starts_with("structure/"))
            {
                report.worldgen += 1;
            }
            // Every item tag the mod holds, in its namespaces or added to another's (`c:`).
            if let Some(("data", _, rest)) = split(&name)
                && rest.starts_with("tags/item/")
                && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
            {
                crate::worldgen::convention_tags(&v, &mut item_tag_conventions);
            }
            if name.starts_with("assets/")
                && (rel.starts_with("models/") || rel.starts_with("blockstates/"))
                && name.ends_with(".json")
                && let Ok(mut model) = serde_json::from_slice::<Value>(&bytes)
                && renamed_assets(&mut model)
            {
                bytes = serde_json::to_vec_pretty(&model).unwrap_or(bytes);
            }
            if let Some(file) = rel
                .strip_prefix("recipe/")
                .filter(|_| name.starts_with("data/"))
            {
                if let Ok(mut recipe) = serde_json::from_slice::<Value>(&bytes) {
                    tags_used(&recipe, &mut convention);
                    let renamed = renamed_ids(&mut recipe);
                    // Kept, so its conditions passed (`recipe_off`): 26.3 has no use for them.
                    let vanillas = recipe["type"]
                        .as_str()
                        .is_some_and(|t| t.starts_with("minecraft:"));
                    let answered = if vanillas {
                        (recipe.as_object_mut())
                            .is_some_and(|o| o.remove("neoforge:conditions").is_some())
                    } else {
                        drop_unanswered_conditions(&mut recipe)
                    };
                    let old_result = result_before_1_20_5(&recipe);
                    let upgraded = !old_result && upgrade_recipe(&mut recipe);
                    if upgraded {
                        report.recipes_upgraded += 1;
                    } else {
                        report.recipes_old_result += usize::from(old_result);
                        report.recipes_kept.push(file.to_owned());
                    }
                    if upgraded || renamed || answered {
                        bytes = serde_json::to_vec_pretty(&recipe).unwrap_or(bytes);
                    }
                    // A custom type of the mod's own is a machine's, if its
                    // recipes are plain processing ones ([crate::machine]).
                    if recipe["type"]
                        .as_str()
                        .and_then(|t| t.split_once(':'))
                        .is_some_and(|(ns, _)| ns == id.as_str())
                    {
                        machine_files.push((name.clone(), file.to_owned(), recipe.clone()));
                    }
                }
            } else if let Some(kind) = rel
                .strip_prefix("worldgen/")
                .and_then(|r| r.split_once('/'))
                .map(|(kind, _)| kind)
                .filter(|_| name.starts_with("data/") && name.ends_with(".json"))
            {
                if let Ok(mut v) = serde_json::from_slice::<Value>(&bytes) {
                    if kind == "structure" {
                        crate::worldgen::convention_tags(&v["biomes"], &mut biome_conventions);
                    }
                    let types = &mut report.worldgen_types;
                    let carried = crate::processors::carry(
                        kind,
                        &mut v,
                        &processor_data,
                        &mut types.processors_carried,
                    ) | crate::processors::rule_tests(
                        kind,
                        &mut v,
                        &mut types.rule_tests_carried,
                    );
                    let mut changed =
                        crate::worldgen::upgrade(kind, &mut v, types, &set_tags) || carried;
                    if kind == "biome" {
                        changed |= crate::worldgen::drop_carvers(&mut v, &java_carvers);
                    }
                    if kind == "structure" {
                        let path = rel.trim_start_matches("worldgen/structure/");
                        let structure = format!("{ns}:{}", path.trim_end_matches(".json"));
                        changed |=
                            crate::worldgen::add_piece_counts(&structure, &mut v, &piece_counts);
                    }
                    if changed {
                        bytes = serde_json::to_vec_pretty(&v).unwrap_or(bytes);
                    }
                }
            } else if let Some(path) = rel
                .strip_prefix("lithostitched/worldgen_modifier/")
                .filter(|_| name.starts_with("data/") && name.ends_with(".json"))
            {
                // Additions to other sets and pools, as files the game merges.
                let modifier = serde_json::from_slice::<Value>(&bytes).ok();
                let types = &mut report.worldgen_types;
                let modifier =
                    modifier.and_then(|v| crate::lithostitched::modifier(&v, loaded, types));
                if let Some(("biome_modifier", file)) = &modifier {
                    crate::worldgen::convention_tags(&file["biomes"], &mut biome_conventions);
                    let to = format!("data/{id}/neoforge/biome_modifier/lithostitched/{path}");
                    write(
                        &inside.join(to),
                        &serde_json::to_vec_pretty(file).unwrap_or_default(),
                    )?;
                } else if let Some((kind, mut added)) = modifier {
                    crate::processors::carry(
                        kind,
                        &mut added,
                        &processor_data,
                        &mut types.processors_carried,
                    );
                    crate::processors::rule_tests(kind, &mut added, &mut types.rule_tests_carried);
                    crate::worldgen::upgrade(kind, &mut added, types, &set_tags);
                    let to = format!(
                        "data/{id}/worldgen/{kind}/{}/{path}",
                        crate::worldgen::ADDED
                    );
                    write(
                        &inside.join(to),
                        &serde_json::to_vec_pretty(&added).unwrap_or_default(),
                    )?;
                }
            } else if rel.starts_with("trial_spawner/")
                && name.starts_with("data/")
                && name.ends_with(".json")
            {
                // Trial spawner configs (Moog's arenas): their mobs' NBT.
                if let Ok(mut config) = serde_json::from_slice::<Value>(&bytes)
                    && crate::processors::upgrade_trial_spawner(&mut config)
                {
                    bytes = serde_json::to_vec_pretty(&config).unwrap_or(bytes);
                }
            } else if rel.starts_with("tags/worldgen/biome/") && name.starts_with("data/") {
                if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                    crate::worldgen::convention_tags(&v, &mut biome_conventions);
                }
            } else if (rel.starts_with("neoforge/biome_modifier/")
                || rel.starts_with("forge/biome_modifier/"))
                && name.starts_with("data/")
                && name.ends_with(".json")
            {
                if let Ok(mut v) = serde_json::from_slice::<Value>(&bytes) {
                    // A mod's own modifier type the game skips, as NeoForge's.
                    let types = &mut report.worldgen_types;
                    if let Some((kind, more)) =
                        crate::biome_modifiers::translate(&mut v, &mut types.rules_lost)
                    {
                        *types.biome_modifiers_translated.entry(kind).or_default() += 1;
                        bytes = serde_json::to_vec_pretty(&v).unwrap_or(bytes);
                        // What one modifier of the mod's adds more than once, beside it
                        // (`<name>_2.json`...), under names the jar doesn't use.
                        let stem = name.strip_suffix(".json").unwrap_or(&name);
                        let mut n = 2;
                        for other in &more {
                            let mut file = format!("{stem}_{n}.json");
                            while present.contains(file.as_str()) {
                                n += 1;
                                file = format!("{stem}_{n}.json");
                            }
                            n += 1;
                            let text = serde_json::to_vec_pretty(other).unwrap_or_default();
                            write(&inside.join(&file), &text)?;
                            crate::worldgen::convention_tags(
                                &other["biomes"],
                                &mut biome_conventions,
                            );
                        }
                    }
                    // The biomes a modifier changes, often by the loader's tags (`#c:is_overworld`).
                    crate::worldgen::convention_tags(&v["biomes"], &mut biome_conventions);
                }
            } else if rel.starts_with("damage_type/")
                && name.starts_with("data/")
                && name.ends_with(".json")
            {
                if let Ok(mut damage) = serde_json::from_slice::<Value>(&bytes) {
                    let defaulted = java_damage_values(&mut damage);
                    for field in &defaulted {
                        *report
                            .damage_types_defaulted
                            .entry(field.clone())
                            .or_default() += 1;
                    }
                    if !defaulted.is_empty() {
                        bytes = serde_json::to_vec_pretty(&damage).unwrap_or(bytes);
                    }
                }
            } else if rel.starts_with("advancement/")
                && name.starts_with("data/")
                && name.ends_with(".json")
            {
                if let Ok(mut advancement) = serde_json::from_slice::<Value>(&bytes)
                    && upgrade_advancement(&mut advancement)
                {
                    report.advancements_upgraded += 1;
                    bytes = serde_json::to_vec_pretty(&advancement).unwrap_or(bytes);
                }
            } else if rel.starts_with("loot_table/") && name.starts_with("data/") {
                if let Some(b) = rel
                    .strip_prefix("loot_table/blocks/")
                    .and_then(|b| b.strip_suffix(".json"))
                    .filter(|_| own)
                {
                    block_loot.insert(b.to_owned());
                }
                if let Ok(mut table) = serde_json::from_slice::<Value>(&bytes) {
                    let before = table.clone();
                    upgrade_loot(&mut table);
                    renamed_ids(&mut table);
                    if table != before {
                        report.loot_tables_upgraded += 1;
                        bytes = serde_json::to_vec_pretty(&table).unwrap_or(bytes);
                    }
                }
            } else if rel.starts_with("loot_modifiers/")
                && name.starts_with("data/")
                && name.ends_with(".json")
            {
                // A global loot modifier's `conditions` list is one `condition` in 26.3's
                // NeoForge, and the game refuses a file with the list. A mod's own type stays
                // as it was, and so does a malformed file, for the game to refuse.
                if let Ok(mut modifier) = serde_json::from_slice::<Value>(&bytes)
                    && modifier["type"] == "neoforge:add_table"
                    && modifier["conditions"].is_array()
                {
                    let before = modifier.clone();
                    upgrade_loot(&mut modifier);
                    renamed_ids(&mut modifier);
                    if modifier != before {
                        report.loot_modifiers_upgraded += 1;
                        bytes = serde_json::to_vec_pretty(&modifier).unwrap_or(bytes);
                    }
                }
            } else if rel.starts_with("predicate/")
                && name.starts_with("data/")
                && name.ends_with(".json")
            {
                if let Ok(mut predicate) = serde_json::from_slice::<Value>(&bytes) {
                    let before = predicate.clone();
                    upgrade_predicate(&mut predicate);
                    renamed_ids(&mut predicate);
                    if predicate != before {
                        report.predicates_upgraded += 1;
                        bytes = serde_json::to_vec_pretty(&predicate).unwrap_or(bytes);
                    }
                }
            } else if let Some(b) = rel
                .strip_prefix("blockstates/")
                .and_then(|b| b.strip_suffix(".json"))
                .filter(|_| own)
            {
                if let Ok(v) = serde_json::from_slice(&bytes) {
                    blockstates.insert(b.to_owned(), v);
                }
            } else if let Some(m) = rel
                .strip_prefix("models/item/")
                .and_then(|m| m.strip_suffix(".json"))
                .filter(|_| own)
            {
                item_models.insert(m.to_owned());
                let model: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                for o in model["overrides"].as_array().into_iter().flatten() {
                    // A target without a namespace is vanilla's, not the mod's.
                    let target = o["model"].as_str().and_then(|t| t.split_once(':'));
                    if let Some(v) = target
                        .filter(|(ns, _)| *ns == id)
                        .and_then(|(_, path)| path.strip_prefix("item/"))
                        .filter(|v| *v != m)
                    {
                        model_overrides
                            .entry(m.to_owned())
                            .or_default()
                            .insert(v.to_owned());
                    }
                }
            }
        }
        write(&dest, &bytes)?;
    }
    // Entries the mod adds to other structure sets in Java code, for the
    // structures it has.
    for (file, set, entries) in crate::legacy_structure_mods::ctov::code_set_entries(id) {
        let entries: Vec<Value> = entries
            .into_iter()
            .filter(|(s, _)| {
                s.split_once(':').is_some_and(|(ns, path)| {
                    inside
                        .join(format!("data/{ns}/worldgen/structure/{path}.json"))
                        .exists()
                })
            })
            .map(|(structure, weight)| json!({"structure": structure, "weight": weight}))
            .collect();
        if entries.is_empty() {
            continue;
        }
        let added = &mut report.worldgen_types.added_to;
        *added.entry(set.to_owned()).or_default() += entries.len();
        let to = format!(
            "data/{id}/worldgen/structure_set/{}/{file}.json",
            crate::worldgen::ADDED
        );
        let v = json!({"horizon:add_to": set, "structures": entries});
        write(
            &inside.join(to),
            &serde_json::to_vec_pretty(&v).unwrap_or_default(),
        )?;
    }
    let variants = variant_models(&model_overrides);
    let registered = |m: &str| facts.is_some_and(|f| f.items.contains_key(&format!("{id}:{m}")));
    item_models.retain(|m| !variants.contains(m) || registered(m));
    // 1.21.4 moved item models behind `items/<name>.json` definitions.
    for m in &item_models {
        let def = inside.join(format!("assets/{id}/items/{m}.json"));
        if !def.exists() {
            let model =
                json!({"model": {"type": "minecraft:model", "model": format!("{id}:item/{m}")}});
            write(&def, &serde_json::to_vec_pretty(&model).unwrap_or_default())?;
            report.item_definitions_added += 1;
        }
    }
    // The loader's convention biome tags the structures, biome modifiers and
    // their tags name (NeoForge's `c:is_plains`...): the game has no loader, so
    // they come along.
    let no_tags = BTreeMap::new();
    let biomes = conventions.get("worldgen/biome").unwrap_or(&no_tags);
    for tag in crate::worldgen::with_included(&biome_conventions, biomes) {
        let file = inside.join(format!("data/c/tags/worldgen/biome/{tag}.json"));
        if !file.exists() {
            write(
                &file,
                &serde_json::to_vec_pretty(&biomes[&tag]).unwrap_or_default(),
            )?;
            report.convention_biome_tags += 1;
        }
    }
    let decl = inside.join(format!("data/{id}/horizon"));
    let write_decl = |kind: &str, name: &str, v: &Value| {
        let text = serde_json::to_vec_pretty(v).unwrap_or_default();
        write(&decl.join(format!("{kind}/{name}.json")), &text)
    };
    if let Some(facts) = facts {
        report.oracle = true;
        let prefix = format!("{id}:");
        let mut declared = BTreeSet::new();
        for (full, block) in facts.blocks.range(prefix.clone()..) {
            let Some(b) = full.strip_prefix(&prefix) else {
                break;
            };
            let Some(choice) = facts.template(full, allowed) else {
                let props: Vec<&str> = block.properties.keys().map(String::as_str).collect();
                let why = format!(
                    "no vanilla {} with properties [{}]",
                    block.vanilla_class().rsplit('.').next().unwrap_or(""),
                    props.join(", ")
                );
                report.blocks_unknown.insert(b.to_owned(), why);
                continue;
            };
            let mut v = json!({"template": choice.template, "properties": choice.properties});
            if !choice.state_properties.is_empty() {
                v["state_properties"] = json!(choice.state_properties);
                v["default_state"] = json!(choice.default_state);
            }
            for (key, table) in choice.shapes {
                v[key] = table;
            }
            if block.item == "minecraft:air" {
                v["item"] = json!(false);
            } else if block.item != *full {
                v["item"] = json!(false);
                report
                    .differences
                    .entry(b.to_owned())
                    .or_default()
                    .push(format!("its item is {}", block.item));
            } else {
                declared.insert(full.clone());
                let drop = (!block_loot.contains(b))
                    .then(|| block.drops_itself(full))
                    .flatten();
                if let Some(drop) = drop {
                    let mut entry = json!({"type": "minecraft:item", "name": full});
                    if let crate::oracle::SelfDrop::When(property, value) = drop {
                        entry["condition"] = json!({
                            "type": "minecraft:match_block",
                            "blocks": full,
                            "state": {property: value}
                        });
                    }
                    let table = json!({
                        "type": "minecraft:block",
                        "pools": [{
                            "condition": {"type": "minecraft:survives_explosion"},
                            "entries": [entry],
                            "rolls": 1
                        }],
                        "random_sequence": format!("{id}:blocks/{b}")
                    });
                    let file = inside.join(format!("data/{id}/loot_table/blocks/{b}.json"));
                    write(
                        &file,
                        &serde_json::to_vec_pretty(&table).unwrap_or_default(),
                    )?;
                    report.loot_tables_added += 1;
                }
            }
            write_decl("block", b, &v)?;
            report.blocks.insert(b.to_owned(), choice.template);
            if !choice.differences.is_empty() {
                report
                    .differences
                    .entry(b.to_owned())
                    .or_default()
                    .extend(choice.differences);
            }
        }
        for (full, item) in facts.items.range(prefix.clone()..) {
            let Some(name) = full.strip_prefix(&prefix) else {
                break;
            };
            if declared.contains(full) {
                continue;
            }
            // The block it places must be carried: a vanilla one or one of this mod's declared ones.
            if item.block.as_ref().is_some_and(|b| {
                !b.starts_with("minecraft:")
                    && !b
                        .strip_prefix(&prefix)
                        .is_some_and(|b| report.blocks.contains_key(b))
            }) {
                report
                    .items_unknown
                    .insert(name.to_owned(), "its block is left out".into());
                continue;
            }
            match facts.item(full, &owned) {
                Ok((v, differences)) => {
                    write_decl("item", name, &v)?;
                    report.items += 1;
                    if !differences.is_empty() {
                        report.differences.insert(name.to_owned(), differences);
                    }
                }
                Err(e) => {
                    report.items_unknown.insert(name.to_owned(), e);
                }
            }
        }
        // 26.3 draws worn armour from an equipment asset per material, in the mod's own namespaces.
        let mut materials = BTreeSet::new();
        for (full, item) in facts.items.range(prefix.clone()..) {
            if !full.starts_with(&prefix) {
                break;
            }
            let Some(armor) = &item.armor else { continue };
            let Some((ns, path)) = armor.material.split_once(':') else {
                continue;
            };
            if !owned.contains(&ns) || !materials.insert(armor.material.clone()) {
                continue;
            }
            let Some((asset, copies)) = armor.equipment() else {
                continue;
            };
            for (from, to) in copies {
                if let Ok(bytes) = fs::read(inside.join(&from)) {
                    write(&inside.join(to), &bytes)?;
                }
            }
            let text = serde_json::to_vec_pretty(&asset).unwrap_or_default();
            write(
                &inside.join(format!("assets/{ns}/equipment/{path}.json")),
                &text,
            )?;
            report.equipment += 1;
        }
        // Convention tags are NeoForge's and the pack's: the recipes get the
        // members the oracle saw, those of vanilla and of this mod.
        for tag in &convention {
            let Some(path) = tag.strip_prefix("c:") else {
                continue;
            };
            let file = inside.join(format!("data/c/tags/item/{path}.json"));
            if file.exists() {
                continue;
            }
            if let Some(members) = facts.tag_members("item", tag, id) {
                let v = json!({"values": members});
                write(&file, &serde_json::to_vec_pretty(&v).unwrap_or_default())?;
                report.convention_tags += 1;
            }
        }
    } else {
        // A block the jar tags `mineable/pickaxe` is stone, not the oak the shape alone guesses:
        // it neither burns nor takes oak's sounds, tool, hardness or press rules.
        let pickaxe = tagged_pickaxe(&inside);
        for (b, state) in &blockstates {
            let template =
                block_template(b, state).map(|t| match pickaxe.contains(&format!("{id}:{b}")) {
                    true => stone_template(t),
                    false => t,
                });
            match template {
                Some(t) if allowed(t) => {
                    write_decl("block", b, &json!({"template": t}))?;
                    report.blocks.insert(b.clone(), t.to_owned());
                }
                // A declaration naming a block the game lacks fails the whole
                // content root at start.
                Some(t) => {
                    let why = format!("template {t} is not one of the game's blocks");
                    report.blocks_unknown.insert(b.clone(), why);
                }
                None => {
                    let props: Vec<String> = properties(state).into_iter().collect();
                    let why = format!("no template for properties [{}]", props.join(", "));
                    report.blocks_unknown.insert(b.clone(), why);
                }
            }
        }
        // Without the oracle's classes an armour piece is known by its vanilla armour tag:
        // worn in its slot, one to a stack.
        let timed = crate::classes::finish::collect(&mut zip, id);
        let armor = tagged_armor(&inside);
        for m in item_models.iter().filter(|m| !blockstates.contains_key(*m)) {
            let mut v = json!({"template": "minecraft:stick"});
            if let Some(slot) = armor.get(&format!("{id}:{m}")) {
                v["max_stack_size"] = json!(1);
                v["components"] = json!({"minecraft:equippable": {"slot": slot}});
            } else if let Some(action) = timed.get(m) {
                match action {
                    Ok(ticks) => v["shrink_after_ticks"] = json!(ticks),
                    Err(why) => {
                        report.unsupported_item_use.insert(m.clone(), why.clone());
                    }
                }
            }
            write_decl("item", m, &v)?;
            report.items += 1;
        }
    }
    // The loader's own convention item tags the recipes and the mod's own item tags name
    // (NeoForge's `c:dusts/redstone`, whose members are vanilla's): the game has no loader, so
    // they come along with the convention tags they include, as NeoForge merges them with the
    // mods' own. A tag the mod holds itself (or the oracle filled in above) gets the loader's
    // members added, unless it replaces.
    let items = conventions.get("item").unwrap_or(&no_tags);
    let named: BTreeSet<String> = convention
        .iter()
        .filter_map(|t| t.strip_prefix("c:"))
        .map(str::to_owned)
        .chain(item_tag_conventions)
        .collect();
    for tag in crate::worldgen::with_included(&named, items) {
        let mut loader = items[&tag].clone();
        renamed_ids(&mut loader);
        let file = inside.join(format!("data/c/tags/item/{tag}.json"));
        let merged = match fs::read(&file) {
            Err(_) => Some(loader),
            Ok(bytes) => {
                // A file that isn't a tag object is left as the mod ships it.
                let Ok(mut own @ Value::Object(_)) = serde_json::from_slice::<Value>(&bytes) else {
                    continue;
                };
                if own["replace"].as_bool() == Some(true) {
                    continue;
                }
                let have = own["values"].as_array().cloned().unwrap_or_default();
                let added: Vec<Value> = loader["values"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|v| !have.contains(v))
                    .cloned()
                    .collect();
                (!added.is_empty()).then(|| {
                    own["values"] = Value::Array(have.into_iter().chain(added).collect());
                    own
                })
            }
        };
        if let Some(tag_file) = merged {
            write(
                &file,
                &serde_json::to_vec_pretty(&tag_file).unwrap_or_default(),
            )?;
            report.convention_item_tags += 1;
        }
    }
    let owned: Vec<String> = owned.iter().map(|n| n.to_string()).collect();
    let owned: Vec<&str> = owned.iter().map(String::as_str).collect();
    unregistered_files(&inside, &outside, id, &owned, &mut report)?;
    // One of those isn't carried after all.
    let unregistered = &report.recipes_unregistered;
    report
        .recipes_moved
        .retain(|_, to| !unregistered.contains(to));
    // A mod's own processing recipes become machine declarations the game ticks
    // from when no native mod claims the block (`horizon/machine/`). A recipe
    // moved to `outside/` above leaves its machine out too.
    let carried: Vec<(&str, &Value)> = machine_files
        .iter()
        .filter(|(entry, _, _)| !report.recipes_unregistered.contains(entry))
        .map(|(_, file, recipe)| (file.as_str(), recipe))
        .collect();
    let mut converted_files: BTreeMap<&str, usize> = BTreeMap::new();
    for (kind, (machine, sources)) in crate::machine::machines_with_files(carried, id) {
        let Some((ns, path)) = kind.split_once(':') else {
            continue;
        };
        // The type names a folder under machine/: no component may climb out of it.
        if !crate::machine::safe_path(path) {
            continue;
        }
        let bytes = serde_json::to_vec_pretty(&machine).unwrap_or_default();
        // The loader refuses a declaration file this big, and the whole mod with it.
        if bytes.len() as u64 > horizon_mod_package::content::MAX_FILE {
            continue;
        }
        write(
            &inside.join(format!("data/{ns}/horizon/machine/{path}.json")),
            &bytes,
        )?;
        report.machines += 1;
        report.machine_recipes += machine.recipes.len();
        for file in sources {
            *converted_files.entry(file).or_default() += 1;
        }
    }
    // Recipes written as machine declarations are ported, not skipped custom types.
    if !converted_files.is_empty() {
        report
            .recipes_kept
            .retain(|f| match converted_files.get_mut(f.as_str()) {
                Some(n) if *n > 0 => {
                    *n -= 1;
                    false
                }
                _ => true,
            });
    }
    let q = |s: &str| toml::Value::String(s.to_owned()).to_string();
    if folder != *id {
        report.namespaces.retain(|n| *n != folder);
        report.namespaces.insert(0, id.clone());
    }
    let name = if info.name.is_empty() { id } else { &info.name };
    let mut manifest = format!(
        "# Carried over from {jar} by horizon-port-pack, for local use only.\n# Licence: {license}\nid = {}\nname = {}\nversion = {}\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n",
        q(&folder),
        q(name),
        q(&manifest_version(&info.version)),
        // In a `#` comment: a line break from the jar would end it and write keys of its own.
        jar = jar
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .replace(|c: char| c.is_control(), " "),
        license = if info.license.is_empty() {
            "not stated".to_owned()
        } else {
            info.license.replace(|c: char| c.is_control(), " ")
        },
    );
    if !report.namespaces.is_empty() {
        let list: Vec<String> = report.namespaces.iter().map(|n| q(n)).collect();
        manifest.push_str(&format!("namespaces = [{}]\n", list.join(", ")));
    }
    write(&inside.join("horizon-mod.toml"), manifest.as_bytes())?;
    write(
        &out.join("carry-report.json"),
        &serde_json::to_vec_pretty(&report).unwrap_or_default(),
    )?;
    Ok(report)
}

/// Drops the conditions of a kept recipe that only a mod's own code can answer (a config flag's):
/// all of a kept recipe's passed (`recipe_off`), and Horizon refuses to start over a recipe with
/// one it doesn't know. NeoForge's own stay. True when the recipe changed.
fn drop_unanswered_conditions(recipe: &mut Value) -> bool {
    fn known(condition: &Value) -> bool {
        condition["type"]
            .as_str()
            .is_some_and(|t| t.starts_with("neoforge:"))
            && (condition["values"].as_array().into_iter().flatten())
                .chain(condition.get("value").filter(|v| v.is_object()))
                .all(known)
    }
    let Some(list) = recipe
        .get_mut("neoforge:conditions")
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    let before = list.len();
    list.retain(known);
    let (after, empty) = (list.len(), list.is_empty());
    if empty {
        recipe
            .as_object_mut()
            .map(|o| o.remove("neoforge:conditions"));
    }
    after != before
}

/// A recipe of the mod's whose `neoforge:conditions` fail, so NeoForge never loads it: with the
/// oracle, one it didn't load (a mod's own conditions, such as config flags, are only known
/// there); without, NeoForge's own conditions read as the pack ports mods along.
fn recipe_off(
    name: &str,
    bytes: &[u8],
    facts: Option<&Facts>,
    loaded: &dyn Fn(&str) -> bool,
) -> bool {
    let Some(("data", ns, rest)) = split(name) else {
        return false;
    };
    let Some(path) = rest
        .strip_prefix("recipe/")
        .and_then(|r| r.strip_suffix(".json"))
    else {
        return false;
    };
    let Ok(recipe) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    if recipe.get("neoforge:conditions").is_none() {
        return false;
    }
    let prefix = format!("{ns}:");
    let of_mod = facts.and_then(|f| f.recipes.as_ref()).filter(|r| {
        r.range(prefix.clone()..)
            .next()
            .is_some_and(|(k, _)| k.starts_with(&prefix))
    });
    match of_mod {
        Some(r) => !r.contains_key(&format!("{prefix}{path}")),
        None => !crate::lithostitched::conditions_pass(&recipe, loaded),
    }
}

/// A recipe of `data/<mod>/recipes/`, 1.20's folder, in a mod the oracle ran: 1.21 reads only
/// `recipe/`, so the real game has none of them unless the oracle says otherwise.
fn recipe_never_read(name: &str, facts: Option<&Facts>) -> bool {
    let (Some(facts), Some(("data", ns, rest))) = (facts, split(name)) else {
        return false;
    };
    let (Some(recipes), Some(path)) = (
        &facts.recipes,
        rest.strip_prefix("recipe/")
            .and_then(|r| r.strip_suffix(".json")),
    ) else {
        return false;
    };
    facts.namespaces.contains(ns) && !recipes.contains_key(&format!("{ns}:{path}"))
}

/// The path under the mod's own id for a recipe it keeps in another namespace (`data/minecraft/recipe/`,
/// a mod's it adds to), when the recipe makes an item of the mod's own: a content mod can't add files
/// there, and the namespace only names the recipe. `None` for any other file, and where the mod has a
/// recipe of that name.
fn own_recipe_path(
    name: &str,
    bytes: &[u8],
    owned: &[&str],
    taken: &BTreeSet<String>,
) -> Option<String> {
    let ("data", ns, rest) = split(name)? else {
        return None;
    };
    if owned.contains(&ns) || !rest.starts_with("recipe/") || !rest.ends_with(".json") {
        return None;
    }
    let recipe = lenient_json(bytes)?;
    let own = recipe_results(&recipe).iter().any(|item| {
        item.split_once(':')
            .is_some_and(|(ns, _)| owned.contains(&ns))
    });
    let to = format!("data/{}/{rest}", owned.first()?);
    (own && !taken.contains(&to)).then_some(to)
}

/// The items a recipe makes, from every output key the machine converter reads
/// (`result`, `output`, `results`, `outputs`): a bare id, an object's `id` or `item`, or a list
/// of them.
fn recipe_results(recipe: &Value) -> Vec<&str> {
    ["result", "output", "results", "outputs"]
        .iter()
        .filter_map(|key| recipe.get(*key))
        .flat_map(|v| match v {
            Value::Array(list) => list.iter().collect::<Vec<&Value>>(),
            one => vec![one],
        })
        .filter_map(|v| {
            v.as_str()
                .or_else(|| v["id"].as_str())
                .or_else(|| v["item"].as_str())
        })
        .collect()
}

/// The jar's version as the game reads one ([`parse_version`]): kept when it parses; else its leading numbers
/// (`0.0.0` when it has none, as for a NeoForge `${file.jarVersion}` with no `Implementation-Version`, which
/// NeoForge itself shows as `0.0NONE`) with the jar's own text as build metadata. The game refuses a manifest
/// whose version doesn't parse, so the whole mod would be left out.
fn manifest_version(version: &str) -> String {
    if parse_version(version).is_ok() {
        return version.to_owned();
    }
    let numbers = version
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .map_or(version, |end| &version[..end]);
    let mut core: Vec<&str> = numbers
        .split('.')
        .filter(|n| !n.is_empty())
        .take(3)
        .collect();
    core.resize(3, "0");
    let core = core
        .iter()
        .map(|n| n.trim_start_matches('0').to_owned())
        .map(|n| if n.is_empty() { "0".to_owned() } else { n })
        .collect::<Vec<_>>()
        .join(".");
    // A number too large for the game's reader (over u64) keeps only the build metadata.
    let core = if parse_version(&core).is_ok() {
        core
    } else {
        "0.0.0".to_owned()
    };
    let build: String = version
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    if build.is_empty() {
        core
    } else {
        format!("{core}+{build}")
    }
}

/// The items a recipe takes, in any of vanilla's ingredient keys: a bare id, an object's `item`, or
/// a list or pattern map of them. A `#tag` isn't an item.
fn recipe_ingredients(recipe: &Value) -> Vec<&str> {
    fn items<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
        match v {
            Value::String(item) if !item.starts_with('#') => out.push(item),
            Value::Array(list) => list.iter().for_each(|v| items(v, out)),
            Value::Object(map) if !parts(map).is_empty() => parts(map)
                .iter()
                .filter_map(|field| map.get(*field))
                .for_each(|v| items(v, out)),
            Value::Object(map) => out.extend(map.get("item").and_then(Value::as_str)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for key in ["ingredient", "ingredients", "base", "addition", "template"] {
        items(&recipe[key], &mut out);
    }
    for symbol in recipe["key"]
        .as_object()
        .into_iter()
        .flat_map(|key| key.values())
    {
        items(symbol, &mut out);
    }
    out
}

/// What a loot table names, at any depth. `items`: its item entries, `set_item`'s item and the item
/// predicates' `items`. `tables`: its nested tables and `set_loot_table`'s, the ones the game binds
/// at load. A `#tag` is neither, and custom data isn't read: its keys are the mod's.
fn loot_names<'a>(table: &'a Value, items: &mut Vec<&'a str>, tables: &mut Vec<&'a str>) {
    fn names<'a>(v: Option<&'a Value>, out: &mut Vec<&'a str>) {
        match v {
            Some(Value::String(name)) => out.push(name),
            Some(Value::Array(names)) => out.extend(names.iter().filter_map(Value::as_str)),
            _ => {}
        }
    }
    match table {
        Value::Array(list) => list.iter().for_each(|v| loot_names(v, items, tables)),
        Value::Object(map) => {
            let is = |key: &str, kind: &str| {
                map.get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|v| v.strip_prefix("minecraft:").unwrap_or(v) == kind)
            };
            if is("type", "item") {
                items.extend(map.get("name").and_then(Value::as_str));
            }
            if is("type", "set_item") || is("function", "set_item") {
                items.extend(map.get("item").and_then(Value::as_str));
            }
            names(map.get("items"), items);
            if is("type", "loot_table") {
                names(map.get("value"), tables);
            }
            if is("type", "set_loot_table") || is("function", "set_loot_table") {
                tables.extend(map.get("loot_table_id").and_then(Value::as_str));
            }
            let sets_data = is("type", "set_custom_data") || is("function", "set_custom_data");
            for (key, v) in map {
                let custom = key.strip_prefix("minecraft:").unwrap_or(key) == "custom_data";
                if !custom && !(sets_data && key == "tag") {
                    loot_names(v, items, tables);
                }
            }
        }
        _ => {}
    }
}

/// Whether a recipe or loot table names a data component of the mod's own namespaces in any
/// `components` patch (a result's, an ingredient's, `set_components`', a predicate's; `!` removals
/// too). A content mod declares no component types, so the game finds the id unregistered and
/// refuses the whole pack ("is not a persistent component").
fn own_components(v: &Value, owned: &[&str]) -> bool {
    match v {
        Value::Array(list) => list.iter().any(|v| own_components(v, owned)),
        Value::Object(map) => map.iter().any(|(key, v)| {
            // Custom data is opaque NBT, not a patch (as in `loot_names`).
            let sets_data = ["function", "type"].iter().any(|k| {
                map.get(*k)
                    .and_then(Value::as_str)
                    .is_some_and(|f| f.strip_prefix("minecraft:").unwrap_or(f) == "set_custom_data")
            });
            if key.strip_prefix("minecraft:").unwrap_or(key) == "custom_data"
                || (sets_data && key == "tag")
            {
                return false;
            }
            // `minecraft:components`: an entity predicate's, as `upgrade_entity_predicate` writes it.
            let own = key.strip_prefix("minecraft:").unwrap_or(key) == "components"
                && v.as_object().is_some_and(|patch| {
                    patch.keys().any(|id| {
                        id.trim_start_matches('!')
                            .split_once(':')
                            .is_some_and(|(ns, _)| owned.contains(&ns))
                    })
                });
            own || own_components(v, owned)
        }),
        _ => false,
    }
}

/// Whether one of a recipe's results is a liquid, as NeoForge's `FluidStack` writes one: `{"id", "amount"}`,
/// where an item stack has a `count`.
pub(crate) fn makes_liquid(result: &Value) -> bool {
    result["id"].is_string() && result["amount"].is_number() && result.get("count").is_none()
}

/// The recipe without the liquids it makes.
fn without_liquids(mut recipe: Value) -> Value {
    for key in ["result", "output", "results", "outputs"] {
        match recipe.get_mut(key) {
            Some(Value::Array(list)) => list.retain(|result| !makes_liquid(result)),
            Some(one) if makes_liquid(one) => *one = Value::Null,
            _ => {}
        }
    }
    recipe
}

/// Moves the recipes making or taking an undeclared item of the mod's own namespaces, or naming
/// one of its own data components ([`own_components`]), and the loot tables doing either, from
/// `inside` to `outside` ([`Report::recipes_unregistered`], [`Report::loot_tables_unregistered`]).
/// The declared items are the blocks with their item and the items under `data/<id>/horizon/`.
/// A loot table naming one of the mod's own that isn't in `inside` goes too: the game would find
/// that name unbound.
fn unregistered_files(
    inside: &Path,
    outside: &Path,
    id: &str,
    owned: &[&str],
    report: &mut Report,
) -> Result<(), String> {
    let decl = inside.join(format!("data/{id}/horizon"));
    let mut declared = BTreeSet::new();
    for kind in ["block", "item"] {
        let root = decl.join(kind);
        let mut stack = vec![root.clone()];
        while let Some(d) = stack.pop() {
            for f in fs::read_dir(&d).into_iter().flatten().flatten() {
                let path = f.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                // A declaration in a folder has the folder in its id, as the content loader reads it.
                let rel = path.with_extension("");
                let Some(name) = rel.strip_prefix(&root).ok().and_then(|n| n.to_str()) else {
                    continue;
                };
                let has_item = kind == "item"
                    || fs::read(&path)
                        .ok()
                        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                        .is_none_or(|v| v["item"] != json!(false));
                if has_item {
                    declared.insert(format!("{id}:{}", name.replace('\\', "/")));
                }
            }
        }
    }
    let move_out = |path: &Path, moved: &mut Vec<String>| -> Result<(), String> {
        let rel = path.strip_prefix(inside).map_err(|e| e.to_string())?;
        let to = outside.join(rel);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        fs::rename(path, &to).map_err(|e| format!("{}: {e}", to.display()))?;
        moved.push(rel.to_string_lossy().replace('\\', "/"));
        Ok(())
    };
    // The tables kept so far that name others, with those names.
    let mut nesting: Vec<(PathBuf, Vec<String>)> = Vec::new();
    let folders = owned
        .iter()
        .flat_map(|ns| ["recipe", "loot_table"].map(|kind| (ns, kind)));
    for (ns, kind) in folders {
        let mut stack = vec![inside.join(format!("data/{ns}/{kind}"))];
        while let Some(d) = stack.pop() {
            for f in fs::read_dir(&d).into_iter().flatten().flatten() {
                let path = f.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let Some(file) = fs::read(&path)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                else {
                    continue;
                };
                let solid;
                let mut items = Vec::new();
                let mut tables = Vec::new();
                if kind == "recipe" {
                    solid = without_liquids(file.clone());
                    items = recipe_results(&solid);
                    items.extend(recipe_ingredients(&file));
                } else {
                    loot_names(&file, &mut items, &mut tables);
                }
                let unknown = items.iter().any(|item| {
                    item.split_once(':')
                        .is_some_and(|(n, _)| owned.contains(&n) && !declared.contains(*item))
                }) || own_components(&file, owned);
                if !unknown {
                    if !tables.is_empty() {
                        let tables = tables.into_iter().map(str::to_owned).collect();
                        nesting.push((path, tables));
                    }
                    continue;
                }
                let moved = if kind == "recipe" {
                    &mut report.recipes_unregistered
                } else {
                    &mut report.loot_tables_unregistered
                };
                move_out(&path, moved)?;
                report.copied = report.copied.saturating_sub(1);
            }
        }
    }
    let absent = |table: &String| {
        table.split_once(':').is_some_and(|(ns, path)| {
            owned.contains(&ns)
                && !inside
                    .join(format!("data/{ns}/loot_table/{path}.json"))
                    .exists()
        })
    };
    // Moving a table can strand the ones naming it, so this repeats until none is left.
    loop {
        let stranded: Vec<_> = nesting
            .extract_if(.., |(_, tables)| tables.iter().any(absent))
            .collect();
        if stranded.is_empty() {
            break;
        }
        for (path, _) in &stranded {
            move_out(path, &mut report.loot_tables_unregistered)?;
            report.copied = report.copied.saturating_sub(1);
        }
    }
    report.recipes_unregistered.sort();
    report.loot_tables_unregistered.sort();
    Ok(())
}

/// The items the carried vanilla armour tags (`minecraft:head_armor`...) name, `#tag`s
/// followed through the carried item tags, with the equipment slot each is worn in.
fn tagged_armor(inside: &Path) -> BTreeMap<String, &'static str> {
    fn members(inside: &Path, tag: &str, depth: u8, out: &mut Vec<String>) {
        let Some((ns, path)) = tag.split_once(':') else {
            return;
        };
        let v: Value = fs::read(inside.join(format!("data/{ns}/tags/item/{path}.json")))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        for e in v["values"].as_array().into_iter().flatten() {
            let id = e.as_str().or_else(|| e["id"].as_str()).unwrap_or_default();
            match id.strip_prefix('#') {
                Some(t) if depth < 8 => members(inside, t, depth + 1, out),
                Some(_) => {}
                None => out.push(id.to_owned()),
            }
        }
    }
    let mut out = BTreeMap::new();
    for (tag, slot) in [
        ("head_armor", "head"),
        ("chest_armor", "chest"),
        ("leg_armor", "legs"),
        ("foot_armor", "feet"),
    ] {
        let mut ids = Vec::new();
        members(inside, &format!("minecraft:{tag}"), 0, &mut ids);
        for id in ids {
            out.entry(id).or_insert(slot);
        }
    }
    out
}

/// The stone block of a shape [`TEMPLATES`] guesses as oak: a slab, stairs, button or
/// pressure plate a pickaxe mines. Other templates have no stone twin and stay as they are.
fn stone_template(template: &'static str) -> &'static str {
    match template {
        "minecraft:oak_slab" => "minecraft:stone_slab",
        "minecraft:oak_stairs" => "minecraft:stone_stairs",
        "minecraft:oak_button" => "minecraft:stone_button",
        "minecraft:oak_pressure_plate" => "minecraft:stone_pressure_plate",
        other => other,
    }
}

/// The blocks the carried `minecraft:mineable/pickaxe` tag names, 1.21's `tags/block` and
/// 1.20's `tags/blocks`, `#tag`s followed through the carried block tags.
fn tagged_pickaxe(inside: &Path) -> BTreeSet<String> {
    // Each tag is read once (repeats and cycles are skipped), with no depth limit, as the
    // game's resolver does. A bare `#path` is `minecraft:`'s, and a tag's `tags/block/` file
    // takes precedence over a stale `tags/blocks/` copy the rename kept in place.
    let mut out = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut todo = vec!["minecraft:mineable/pickaxe".to_owned()];
    while let Some(tag) = todo.pop() {
        if !seen.insert(tag.clone()) {
            continue;
        }
        let (ns, path) = tag.split_once(':').unwrap_or(("minecraft", &tag));
        let Some(bytes) = ["block", "blocks"].iter().find_map(|folder| {
            fs::read(inside.join(format!("data/{ns}/tags/{folder}/{path}.json"))).ok()
        }) else {
            continue;
        };
        let v: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        for e in v["values"].as_array().into_iter().flatten() {
            let id = e.as_str().or_else(|| e["id"].as_str()).unwrap_or_default();
            match id.strip_prefix('#') {
                Some(t) if t.contains(':') => todo.push(t.to_owned()),
                Some(t) => todo.push(format!("minecraft:{t}")),
                None => {
                    out.insert(id.to_owned());
                }
            }
        }
    }
    out
}

/// The tags a recipe's ingredients name (`#ns:path` or `{"tag": ...}`).
fn tags_used(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::String(s) => {
            if let Some(t) = s.strip_prefix('#') {
                out.insert(t.to_owned());
            }
        }
        Value::Array(a) => a.iter().for_each(|x| tags_used(x, out)),
        Value::Object(o) => {
            for (k, x) in o {
                match (k.as_str(), x) {
                    ("tag", Value::String(t)) => {
                        out.insert(t.clone());
                    }
                    ("result", _) => {}
                    _ => tags_used(x, out),
                }
            }
        }
        _ => {}
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn recarry_invalidates_the_verdict_before_replacing_content() {
        use crate::{
            inventory::Record,
            report::{self, Status},
        };

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("horizon-recarry-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("example.jar");
        let payload = br#"{"variants":{"":{"model":"example:block/stone"}}}"#;
        let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
        zip.start_file(
            "assets/example/blockstates/stone.json",
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        zip.write_all(payload).unwrap();
        zip.finish().unwrap();
        let work = dir.join("work");
        let out = work.join("mods/example");
        let verdict = out.join("harness/result.json");
        let info = crate::jar::JarInfo {
            mod_id: "example".into(),
            ..Default::default()
        };
        let run = |source: &Path| {
            carry(
                source,
                &info,
                &out,
                None,
                &|_| true,
                &Pack {
                    loaded: &|_| true,
                    mods: &|_| false,
                },
                &BTreeMap::new(),
            )
        };
        let records = [Record {
            key: "example".into(),
            class: "content".into(),
            tier: "data".into(),
            ..Default::default()
        }];
        let row = || report::build(&records, &work).pop().unwrap();
        run(&jar).unwrap();
        fs::create_dir_all(verdict.parent().unwrap()).unwrap();
        let green = br#"{"checks":{"blocks":{"passed":1,"failed":0}}}"#;
        let untouched = work.join("mods/untouched/harness/result.json");
        fs::create_dir_all(untouched.parent().unwrap()).unwrap();
        fs::write(&untouched, green).unwrap();
        for aggregate in [false, true] {
            let result = if aggregate {
                br#"{"passed":true,"checks":{"blocks":{"passed":1,"failed":0}}}"#.as_slice()
            } else {
                green.as_slice()
            };
            fs::write(&verdict, result).unwrap();
            assert_eq!(row().status, Status::Ported);
            run(&jar).unwrap();
            assert_eq!(row().status, Status::Partial);
            assert!(row().reason.contains("harness not run"));
            assert!(!verdict.exists());
            assert_eq!(fs::read(&untouched).unwrap(), green);
        }
        fs::write(&verdict, green).unwrap();
        // An invalid archive has not changed the old content, so its evidence stays valid.
        let bad = dir.join("invalid.jar");
        fs::write(&bad, b"not a zip").unwrap();
        assert!(run(&bad).is_err());
        assert_eq!(row().status, Status::Ported);
        assert_eq!(fs::read(&verdict).unwrap(), green);

        // Opening this ZIP succeeds, but reading its payload fails the CRC after mutation starts.
        let mut corrupt = fs::read(&jar).unwrap();
        let offset = corrupt
            .windows(payload.len())
            .position(|w| w == payload)
            .unwrap();
        corrupt[offset] ^= 1;
        fs::write(&bad, corrupt).unwrap();
        assert!(run(&bad).is_err());
        assert_eq!(row().status, Status::Partial);
        assert!(!verdict.exists());
        run(&jar).unwrap();
        fs::write(&verdict, green).unwrap();
        assert_eq!(row().status, Status::Ported);

        // An invalidation error must leave the carried content alone.
        fs::remove_file(&verdict).unwrap();
        fs::create_dir(&verdict).unwrap();
        let sentinel = out.join("carry/keep.txt");
        fs::write(&sentinel, b"keep").unwrap();
        assert!(run(&jar).is_err());
        assert_eq!(fs::read(&sentinel).unwrap(), b"keep");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// 1.21 named every data folder in the singular, tags' too; a jar holding only
    /// the plural ones is made for 1.20 or older, whichever of them it ships.
    #[test]
    fn old_layout_reads_every_folder_1_21_renamed() {
        let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        for old in [
            "data/m/recipes/a.json",
            "data/m/loot_tables/blocks/a.json",
            "data/m/structures/a.nbt",
            "data/m/advancements/a.json",
            "data/m/tags/blocks/a.json",
            "data/c/tags/items/a.json",
            "data/m/tags/entity_types/a.json",
            "data/m/functions/a.mcfunction",
        ] {
            assert!(
                old_layout(&names(&[old, "assets/m/lang/en_us.json"])),
                "{old}"
            );
        }
        for new in [
            "data/m/recipe/a.json",
            "data/m/structure/a.nbt",
            "data/m/tags/block/a.json",
        ] {
            assert!(!old_layout(&names(&[new])), "{new}");
            // A stale plural folder beside the singular ones is a 1.21 jar.
            assert!(
                !old_layout(&names(&[new, "data/m/tags/blocks/a.json"])),
                "{new}"
            );
        }
        // A 1.20 jar with a tag folder misnamed in the singular (Prominence II's
        // forcemaster-class-mod: 49 files in plural folders, 3 in `tags/entity_type/`).
        assert!(old_layout(&names(&[
            "data/m/recipes/a.json",
            "data/m/recipes/b.json",
            "data/m/tags/items/a.json",
            "data/m/tags/entity_type/a.json",
        ])));
        // Folder entries are no files: a 1.21 jar listing its stale plural folders.
        assert!(!old_layout(&names(&[
            "data/m/recipes/",
            "data/m/tags/blocks/",
            "data/m/recipe/a.json",
        ])));
        // Folders 1.21 kept as they were say nothing either way.
        assert!(!old_layout(&names(&["data/m/worldgen/structure/a.json"])));
        assert!(!old_layout(&names(&["assets/m/lang/en_us.json"])));
    }

    /// Every folder 1.21 renamed, as the Minecraft Wiki's 24w19a and 24w21a notes list them,
    /// maps to its singular name; folders 1.21 kept and folder entries map to nothing.
    #[test]
    fn renames_each_folder_1_21_renamed() {
        for (old, new) in [
            ("data/m/recipes/a.json", "data/m/recipe/a.json"),
            (
                "data/m/loot_tables/blocks/a.json",
                "data/m/loot_table/blocks/a.json",
            ),
            ("data/m/structures/a/b.nbt", "data/m/structure/a/b.nbt"),
            ("data/m/advancements/a.json", "data/m/advancement/a.json"),
            ("data/m/predicates/a.json", "data/m/predicate/a.json"),
            (
                "data/m/item_modifiers/a.json",
                "data/m/item_modifier/a.json",
            ),
            (
                "data/m/functions/a.mcfunction",
                "data/m/function/a.mcfunction",
            ),
            ("data/m/tags/blocks/a.json", "data/m/tags/block/a.json"),
            ("data/c/tags/items/a.json", "data/c/tags/item/a.json"),
            (
                "data/m/tags/entity_types/a.json",
                "data/m/tags/entity_type/a.json",
            ),
            ("data/m/tags/fluids/a.json", "data/m/tags/fluid/a.json"),
            (
                "data/m/tags/game_events/a.json",
                "data/m/tags/game_event/a.json",
            ),
            (
                "data/minecraft/tags/functions/load.json",
                "data/minecraft/tags/function/load.json",
            ),
        ] {
            assert_eq!(renamed_in_1_21(old).as_deref(), Some(new), "{old}");
        }
        for kept in [
            "data/m/recipe/a.json",
            "data/m/tags/block/a.json",
            "data/m/tags/worldgen/biome/a.json",
            "data/m/tags/blocksmith/a.json",
            "data/m/worldgen/structure/a.json",
            "data/m/recipes/",
            "assets/m/recipes/a.json",
        ] {
            assert_eq!(renamed_in_1_21(kept), None, "{kept}");
        }
    }

    fn write_jar(jar: &Path, files: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(fs::File::create(jar).unwrap());
        for (name, body) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(body).unwrap();
        }
        zip.finish().unwrap();
    }

    /// A mod's modifier that adds once per include becomes one file per add, beside its own;
    /// one whose biomes no selector says exactly stays outside.
    #[test]
    fn mod_biome_modifiers_carry_exactly_or_stay_outside() {
        let dir = temp_dir("mod-biome-modifiers");
        let jar = dir.join("fish.jar");
        write_jar(
            &jar,
            &[
                (
                    "data/example/neoforge/biome_modifier/sea.json",
                    br##"{"type": "aquaculture:fish_spawn", "and": false,
                        "spawn": {"type": "example:cod", "weight": 5, "minCount": 1, "maxCount": 2},
                        "includeBiomes": ["#c:is_ocean", "#c:is_beach"],
                        "excludeBiomes": ["#c:is_cold"]}"##,
                ),
                (
                    "data/example/neoforge/biome_modifier/cold_dungeon.json",
                    br##"{"type": "repurposed_structures:additions_temperature_modifier",
                        "biomes": "#c:is_ocean", "feature": "example:dungeon",
                        "step": "underground_structures", "biome_temperature_allowed": "COLD"}"##,
                ),
            ],
        );
        let out = dir.join("out");
        let report = carry_alone(&jar, &out).unwrap();
        let read = |name: &str| -> Value {
            let file = out.join(format!(
                "carry/data/example/neoforge/biome_modifier/{name}.json"
            ));
            serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
        };
        assert_eq!(read("sea")["biomes"]["values"][1], "#c:is_ocean");
        assert_eq!(read("sea_2")["biomes"]["values"][1], "#c:is_beach");
        assert_eq!(read("sea_2")["type"], "neoforge:add_spawns");
        assert!(
            report
                .unreadable
                .contains_key("data/example/neoforge/biome_modifier/cold_dungeon.json")
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    fn carry_alone(jar: &Path, out: &Path) -> Result<Report, String> {
        let info = crate::jar::JarInfo {
            mod_id: "example".into(),
            version: "1.0".into(),
            ..Default::default()
        };
        let pack = Pack {
            loaded: &|_| true,
            mods: &|_| false,
        };
        carry(jar, &info, out, None, &|_| true, &pack, &BTreeMap::new())
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("horizon-{tag}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Without the oracle a slab, stairs, button or pressure plate is guessed from its
    /// properties alone, which are oak's: one the jar tags `mineable/pickaxe` is stone's
    /// instead, so it doesn't burn or press like wood. One without the tag stays oak.
    #[test]
    fn a_pickaxe_tagged_shape_is_carried_as_stone_not_oak() {
        let dir = temp_dir("stone-shapes");
        let jar = dir.join("shapes.jar");
        let slab = br#"{"variants":{"type=bottom":{"model":"minecraft:block/stone_slab"},"type=top":{"model":"minecraft:block/stone_slab_top"},"type=double":{"model":"minecraft:block/stone"}}}"#;
        let stairs = br#"{"variants":{"facing=north,half=bottom,shape=straight":{"model":"minecraft:block/stone_stairs"}}}"#;
        let button = br#"{"variants":{"face=floor,facing=north,powered=false":{"model":"minecraft:block/stone_button"}}}"#;
        let plate = br#"{"variants":{"powered=false":{"model":"minecraft:block/stone_pressure_plate"},"powered=true":{"model":"minecraft:block/stone_pressure_plate_down"}}}"#;
        write_jar(
            &jar,
            &[
                ("assets/example/blockstates/test_stone_slab.json", slab),
                ("assets/example/blockstates/test_stone_stairs.json", stairs),
                ("assets/example/blockstates/test_stone_button.json", button),
                ("assets/example/blockstates/test_stone_plate.json", plate),
                ("assets/example/blockstates/test_plank_slab.json", slab),
                (
                    "data/minecraft/tags/block/mineable/pickaxe.json",
                    br##"{"values":["example:test_stone_slab","example:test_stone_stairs","#example:stone_redstone"]}"##,
                ),
                (
                    "data/example/tags/block/stone_redstone.json",
                    br#"{"values":["example:test_stone_button",{"id":"example:test_stone_plate","required":false}]}"#,
                ),
            ],
        );
        let report = carry_alone(&jar, &dir.join("out")).unwrap();
        assert_eq!(report.blocks["test_stone_slab"], "minecraft:stone_slab");
        assert_eq!(report.blocks["test_stone_stairs"], "minecraft:stone_stairs");
        assert_eq!(report.blocks["test_stone_button"], "minecraft:stone_button");
        assert_eq!(
            report.blocks["test_stone_plate"],
            "minecraft:stone_pressure_plate"
        );
        assert_eq!(report.blocks["test_plank_slab"], "minecraft:oak_slab");
    }

    /// The pickaxe tag is followed as the game resolves tags: a bare `#path` is
    /// `minecraft:`'s, a chain has no depth limit, a tag named twice is read once, and a tag's
    /// `tags/block/` file wins over a stale `tags/blocks/` copy kept beside it.
    #[test]
    fn the_pickaxe_tag_resolves_as_the_game_resolves_tags() {
        let dir = temp_dir("pickaxe-tags");
        let jar = dir.join("tags.jar");
        let slab = br#"{"variants":{"type=bottom":{"model":"minecraft:block/stone_slab"}}}"#;
        let mut files: Vec<(String, Vec<u8>)> = vec![
            (
                "assets/example/blockstates/deep_slab.json".into(),
                slab.to_vec(),
            ),
            (
                "assets/example/blockstates/bare_slab.json".into(),
                slab.to_vec(),
            ),
            (
                "assets/example/blockstates/stale_slab.json".into(),
                slab.to_vec(),
            ),
            (
                "data/minecraft/tags/block/mineable/pickaxe.json".into(),
                br##"{"values":["#example:t0","#example:t0","#custom_stone"]}"##.to_vec(),
            ),
            (
                "data/minecraft/tags/block/custom_stone.json".into(),
                br#"{"values":["example:bare_slab"]}"#.to_vec(),
            ),
            (
                "data/minecraft/tags/blocks/mineable/pickaxe.json".into(),
                br#"{"values":["example:stale_slab"]}"#.to_vec(),
            ),
        ];
        for i in 0..12 {
            let next = if i < 11 {
                format!(r##"{{"values":["#example:t{}","#example:t0"]}}"##, i + 1)
            } else {
                r#"{"values":["example:deep_slab"]}"#.to_owned()
            };
            files.push((
                format!("data/example/tags/block/t{i}.json"),
                next.into_bytes(),
            ));
        }
        let refs: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(p, b)| (p.as_str(), b.as_slice()))
            .collect();
        write_jar(&jar, &refs);
        let report = carry_alone(&jar, &dir.join("out")).unwrap();
        assert_eq!(report.blocks["deep_slab"], "minecraft:stone_slab");
        assert_eq!(report.blocks["bare_slab"], "minecraft:stone_slab");
        assert_eq!(report.blocks["stale_slab"], "minecraft:oak_slab");
    }

    /// A jar made for 1.20 or older names its data folders as before 1.21 (`recipes/`,
    /// `loot_tables/`, `tags/blocks/`), which 26.3 does not read. The carry moves them to
    /// 1.21's names. Their JSON stays 1.20's (a recipe result naming `item`, which 26.3
    /// skips), so the report counts the mod as partial and says why.
    #[test]
    fn a_jar_made_for_1_20_is_carried_under_1_21_folder_names_as_partial() {
        use crate::{
            inventory::Record,
            report::{self, Status},
        };

        let dir = temp_dir("old");
        let jar = dir.join("old.jar");
        let old_recipe = br#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"minecraft:stone"}],"result":{"item":"example:stone"}}"#;
        let tag_1_20 = br#"{"values":["example:stone","example:old"]}"#;
        let tag_1_21 = br#"{"values":["example:stone"]}"#;
        write_jar(
            &jar,
            &[
                (
                    "assets/example/blockstates/stone.json",
                    br#"{"variants":{"":{"model":"example:block/stone"}}}"#,
                ),
                ("data/example/recipes/stone.json", old_recipe),
                (
                    "data/example/recipes/cobble.json",
                    br#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"minecraft:stone"}],"result":{"id":"minecraft:cobblestone"}}"#,
                ),
                (
                    "data/example/loot_tables/blocks/stone.json",
                    br#"{"type":"minecraft:block","pools":[]}"#,
                ),
                ("data/example/structures/hut.nbt", b"\x0a\0\0\0"),
                ("data/example/advancements/root.json", br#"{"criteria":{}}"#),
                ("data/minecraft/tags/blocks/mineable/pickaxe.json", tag_1_20),
                // The same tag under 1.21's name too: that copy is the one the game reads.
                ("data/minecraft/tags/block/mineable/pickaxe.json", tag_1_21),
            ],
        );
        let work = dir.join("work");
        let out = work.join("mods/example");
        let report = carry_alone(&jar, &out).unwrap();
        assert!(report.old_layout);
        assert_eq!(report.folders_renamed, 5);
        let carried = out.join("carry/data");
        for moved in [
            "example/recipe/stone.json",
            "example/recipe/cobble.json",
            "example/loot_table/blocks/stone.json",
            "example/structure/hut.nbt",
            "example/advancement/root.json",
        ] {
            assert!(carried.join(moved).exists(), "{moved}");
        }
        for gone in [
            "example/recipes",
            "example/loot_tables",
            "example/structures",
        ] {
            assert!(!carried.join(gone).exists(), "{gone}");
        }
        let pickaxe = |folder: &str| {
            fs::read(carried.join(format!("minecraft/tags/{folder}/mineable/pickaxe.json")))
                .unwrap()
        };
        assert_eq!(pickaxe("block"), tag_1_21);
        assert_eq!(pickaxe("blocks"), tag_1_20);
        // The 1.20 result is kept as it was, not counted as upgraded.
        assert_eq!(report.recipes_upgraded, 1);
        assert_eq!(report.recipes_kept, ["stone.json"]);
        assert_eq!(report.recipes_old_result, 1);
        let stone: Value =
            serde_json::from_slice(&fs::read(carried.join("example/recipe/stone.json")).unwrap())
                .unwrap();
        assert_eq!(stone, serde_json::from_slice::<Value>(old_recipe).unwrap());

        let records = [Record {
            key: "example".into(),
            class: "content".into(),
            tier: "data".into(),
            jar: Some(jar),
            ..Default::default()
        }];
        // Even a green harness leaves it partial: it checks blocks and items only.
        let verdict = out.join("harness/result.json");
        fs::create_dir_all(verdict.parent().unwrap()).unwrap();
        fs::write(
            &verdict,
            br#"{"checks":{"blocks":{"passed":1,"failed":0}}}"#,
        )
        .unwrap();
        let rows = report::build(&records, &work);
        let row = &rows[0];
        assert_eq!(row.status, Status::Partial);
        assert!(row.old_layout);
        assert!(row.reason.contains("1.20 or older"), "{}", row.reason);
        assert!(!row.reason.contains("  "), "{}", row.reason);
        assert!(
            row.reason
                .contains("(1 recipe result names `item`, which 26.4 skips; NBT"),
            "{}",
            row.reason
        );
        let s = report::summary(&rows);
        assert_eq!((s.needing, s.carried, s.partial, s.later), (1, 1, 1, 0));

        // The recipe count is left out when no result names `item`, and plural past one.
        let report_file = out.join("carry-report.json");
        let mut carried_report: Value =
            serde_json::from_slice(&fs::read(&report_file).unwrap()).unwrap();
        for (n, says) in [(0, "(NBT in loot"), (2, "(2 recipe results name `item`")] {
            carried_report["recipes_old_result"] = json!(n);
            fs::write(&report_file, serde_json::to_vec(&carried_report).unwrap()).unwrap();
            let reason = &report::build(&records, &work)[0].reason;
            assert!(reason.contains(says), "{reason}");
        }

        // An older build's report of the same jar carried nothing: not one Port can carry.
        fs::write(report_file, br#"{"old_layout":true,"copied":0}"#).unwrap();
        let rows = report::build(&records, &work);
        assert_eq!(rows[0].status, Status::NotYet);
        assert!(rows[0].plain.contains("1.20 or older"), "{}", rows[0].plain);
        let s = report::summary(&rows);
        assert_eq!((s.carried, s.ready, s.later), (0, 0, 1));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A 1.21 jar's stale plural folder is not moved over its singular one.
    #[test]
    fn a_1_21_jar_keeps_its_stale_plural_folder_where_it_is() {
        let dir = temp_dir("new");
        let jar = dir.join("new.jar");
        let (stale, current) = (br#"{"values":["a:b"]}"#, br#"{"values":["a:c"]}"#);
        write_jar(
            &jar,
            &[
                ("data/example/tags/items/gems.json", stale),
                ("data/example/tags/item/gems.json", current),
                ("data/example/tags/item/ores.json", current),
            ],
        );
        let out = dir.join("out");
        let report = carry_alone(&jar, &out).unwrap();
        assert!(!report.old_layout);
        assert_eq!(report.folders_renamed, 0);
        let tag = |folder: &str| {
            fs::read(out.join(format!("carry/data/example/tags/{folder}/gems.json"))).unwrap()
        };
        assert_eq!(tag("item"), current);
        assert_eq!(tag("items"), stale);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A 1.21.1 mod's carvers and configured features land in 26.3's folders
    /// (`worldgen/carver`, `worldgen/feature`), the only ones the game reads,
    /// with `config` unwrapped; its biomes name their carvers as a list, as
    /// 26.3's codec reads them.
    #[test]
    fn worldgen_is_carried_in_26_3_folders_and_shape() {
        let dir = temp_dir("worldgen");
        let jar = dir.join("worldgen.jar");
        write_jar(
            &jar,
            &[
                (
                    "data/example/worldgen/configured_carver/deep.json",
                    br##"{"type": "minecraft:canyon", "config": {"probability": 0.02,
                        "y": {"absolute": 20}, "yScale": 3.0,
                        "replaceable": "#minecraft:overworld_carver_replaceables",
                        "lava_level": {"above_bottom": 8},
                        "vertical_rotation": 0.0, "shape": {"thickness": 2.0}}}"##,
                ),
                (
                    "data/example/worldgen/configured_feature/ore.json",
                    br#"{"type": "minecraft:ore", "config": {"size": 5,
                        "discard_chance_on_air_exposure": 0.0, "targets": []}}"#,
                ),
                (
                    "data/example/worldgen/biome/glade.json",
                    br#"{"has_precipitation": true, "temperature": 0.7, "downfall": 0.8,
                        "effects": {"water_color": 4159204}, "features": [],
                        "carvers": {"air": ["example:deep"]},
                        "spawners": {"monster": []}, "spawn_costs": {}}"#,
                ),
            ],
        );
        let out = dir.join("out");
        carry_alone(&jar, &out).unwrap();
        let worldgen = out.join("carry/data/example/worldgen");
        let read = |file: &str| -> Value {
            serde_json::from_slice(&fs::read(worldgen.join(file)).unwrap()).unwrap()
        };
        assert_eq!(
            read("carver/deep.json"),
            json!({"type": "minecraft:canyon", "probability": 0.02, "y": {"absolute": 20},
                "vertical_rotation": 0.0, "shape": {"thickness": 2.0, "y_scale": 3.0}})
        );
        assert_eq!(
            read("feature/ore.json"),
            json!({"type": "minecraft:ore", "size": 5,
                "discard_chance_on_air_exposure": 0.0, "targets": []})
        );
        let biome = read("biome/glade.json");
        assert_eq!(biome["carvers"], json!(["example:deep"]));
        assert_eq!(biome.get("spawners"), None);
        assert!(!worldgen.join("configured_carver").exists());
        assert!(!worldgen.join("configured_feature").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A carver of the mod's own type is Java code the game can't run, and
    /// one such carver refuses the world: it stays outside (read with its
    /// comments, as the carry reads it), and the mod's biomes keep only the
    /// carvers that were carried, dropping inline Java ones too. Another
    /// namespace's Java override stays outside without taking vanilla's
    /// carver out of the biomes.
    #[test]
    fn carvers_written_in_java_stay_outside_and_leave_the_biomes() {
        let dir = temp_dir("java-carvers");
        let jar = dir.join("java-carvers.jar");
        let crater = "data/example/worldgen/configured_carver/crater.json";
        let vent = "data/example/worldgen/configured_carver/vent.json";
        write_jar(
            &jar,
            &[
                (
                    "data/example/worldgen/biome/moon.json",
                    br#"{"has_precipitation": false, "temperature": 0.5, "downfall": 0.0,
                        "effects": {"water_color": 4159204}, "features": [],
                        "carvers": {"air": ["example:crater", "example:rift", "example:vent",
                            "minecraft:cave", {"type": "example:inline", "config": {}}]},
                        "spawners": {}, "spawn_costs": {}}"#,
                ),
                (
                    vent,
                    br#"{"type": /* the mod's */ "example:vent", "config": {"probability": 0.1}}"#,
                ),
                (
                    "data/minecraft/worldgen/configured_carver/cave.json",
                    br#"{"type": "example:caves", "config": {"probability": 0.2}}"#,
                ),
                (
                    crater,
                    br#"{"type": "example:crater", "config": {"probability": 0.1,
                        "y": {"absolute": 60}}}"#,
                ),
                (
                    "data/example/worldgen/configured_carver/rift.json",
                    br#"{"type": "minecraft:canyon", "config": {"probability": 0.02,
                        "y": {"absolute": 20}, "yScale": 3.0, "vertical_rotation": 0.0,
                        "shape": {"thickness": 2.0}}}"#,
                ),
            ],
        );
        let out = dir.join("out");
        let report = carry_alone(&jar, &out).unwrap();
        let worldgen = out.join("carry/data/example/worldgen");
        assert!(!worldgen.join("carver/crater.json").exists());
        assert!(worldgen.join("carver/rift.json").exists());
        assert!(out.join("outside").join(crater).exists());
        assert!(report.unreadable[crater].contains("example:crater"));
        assert!(report.unreadable[vent].contains("example:vent"));
        assert!(!worldgen.join("carver/vent.json").exists());
        let biome: Value =
            serde_json::from_slice(&fs::read(worldgen.join("biome/moon.json")).unwrap()).unwrap();
        assert_eq!(biome["carvers"], json!(["example:rift", "minecraft:cave"]));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// YUNG's pools carry comments, which Minecraft's lenient reader skips;
    /// the carry holds them as plain JSON. A comment marker inside a string
    /// stays, and text that is not JSON without its comments is refused.
    #[test]
    fn reads_json_with_comments_as_minecraft_does() {
        let name = "data/m/worldgen/template_pool/bridge.json";
        let mut bytes = br#"{
  // Pillar w/ chance of unlit beacon
  "elements": [ /* one */ {"weight": 20, "location": "m:a//b#c"} ], # done
  "fallback": "minecraft:empty"
}"#
        .to_vec();
        assert_eq!(unreadable(name, &mut bytes), None);
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            v,
            json!({"elements": [{"weight": 20, "location": "m:a//b#c"}],
                "fallback": "minecraft:empty"})
        );
        let mut plain = br#"{"a": "b\"//"}"#.to_vec();
        assert_eq!(unreadable(name, &mut plain), None);
        assert_eq!(plain, br#"{"a": "b\"//"}"#.to_vec());
        let mut broken = b"{\"a\": 1} trailing".to_vec();
        assert!(
            unreadable(name, &mut broken)
                .unwrap()
                .starts_with("does not parse")
        );
    }

    /// 26.3 predicates dispatch on `type`: a 1.21.1 predicate file keyed by
    /// `condition`, or a list of conditions, is carried in 26.3's shape.
    #[test]
    fn predicate_files_are_carried_in_26_3_shape() {
        let dir = temp_dir("predicates");
        let jar = dir.join("predicates.jar");
        write_jar(
            &jar,
            &[
                (
                    "data/example/predicate/ensnared.json",
                    br##"{"condition":"minecraft:entity_properties","entity":"this","predicate":{"type":"#example:ignores"}}"##,
                ),
                (
                    "data/example/predicate/both.json",
                    br#"[{"condition":"minecraft:random_chance","chance":0.5},{"condition":"minecraft:survives_explosion"}]"#,
                ),
            ],
        );
        let out = dir.join("work/mods/example");
        let report = carry_alone(&jar, &out).unwrap();
        assert_eq!(report.predicates_upgraded, 2);
        let read = |name: &str| -> Value {
            let file = out.join(format!("carry/data/example/predicate/{name}.json"));
            serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
        };
        let ensnared = read("ensnared");
        assert_eq!(
            ensnared,
            json!({"type": "minecraft:entity_properties", "entity": "this",
                "predicate": {"minecraft:entity_type": "#example:ignores"}})
        );
        let both = read("both");
        assert_eq!(both["type"], "minecraft:all_of");
        assert_eq!(both["terms"][0]["type"], "minecraft:random_chance");
        assert_eq!(both["terms"][1]["type"], "minecraft:survives_explosion");
        let _ = fs::remove_dir_all(&dir);
    }

    /// An advancement whose item predicate names a mod's own component or sub-predicate
    /// stays outside, as vanilla refuses it; one with vanilla's alone is carried.
    #[test]
    fn advancements_naming_a_mods_item_predicates_stay_outside() {
        let mut canteen = br#"{"criteria": {"full": {"trigger": "minecraft:inventory_changed",
            "conditions": {"items": [{"predicates": {"m:full_canteen": {}}}]}}}}"#
            .to_vec();
        let why = unreadable("data/m/advancement/full_canteen.json", &mut canteen).unwrap();
        assert!(why.contains("m:full_canteen"), "{why}");
        let mut book = br#"{"criteria": {"book": {"trigger": "minecraft:inventory_changed",
            "conditions": {"items": [{"items": "m:guide", "components": {"m:book": "m:x"}}]}}}}"#
            .to_vec();
        assert!(unreadable("data/m/advancement/book.json", &mut book).is_some());
        let mut damaged = br#"{"criteria": {"worn": {"trigger": "minecraft:inventory_changed",
            "conditions": {"items": [{"predicates": {"minecraft:damage": {"durability": 1}}}]}}}}"#
            .to_vec();
        assert_eq!(
            unreadable("data/m/advancement/worn.json", &mut damaged),
            None
        );
    }

    /// An advancement with a trigger a mod registered in Java stays outside: one unknown
    /// trigger stops the whole world from loading. Vanilla's triggers are carried, with or
    /// without their namespace.
    #[test]
    fn advancements_with_a_mods_trigger_stay_outside() {
        let mut ride = br#"{"criteria": {"a": {"trigger": "minecraft:impossible"},
            "b": {"trigger": "m:ride_builtin"}}}"#
            .to_vec();
        let why = unreadable("data/m/advancement/ride.json", &mut ride).unwrap();
        assert!(why.contains("m:ride_builtin"), "{why}");
        for trigger in ["minecraft:tick", "tick"] {
            let mut own =
                format!(r#"{{"criteria": {{"a": {{"trigger": "{trigger}"}}}}}}"#).into_bytes();
            assert_eq!(unreadable("data/m/advancement/own.json", &mut own), None);
        }
        // Only an advancement has triggers: the same words elsewhere are the mod's own business.
        let text = br#"{"criteria": {"b": {"trigger": "m:ride_builtin"}}}"#;
        for name in [
            "data/m/quests/ride.json",
            "data/m/quests/advancement/ride.json",
            "assets/m/advancement/ride.json",
        ] {
            assert_eq!(unreadable(name, &mut text.to_vec()), None, "{name}");
        }
    }

    /// A death message type or effects a mod added in Java become vanilla's
    /// default; vanilla's own stay.
    #[test]
    fn damage_type_values_of_java_become_the_default() {
        let dir = temp_dir("death-messages");
        let jar = dir.join("damage.jar");
        write_jar(
            &jar,
            &[
                (
                    "data/example/damage_type/melt.json",
                    br#"{"message_id": "example.melt", "scaling": "never", "exhaustion": 0.1,
                        "effects": "example:pinch", "death_message_type": "example:melt"}"#,
                ),
                (
                    "data/example/damage_type/drop.json",
                    br#"{"message_id": "example.drop", "scaling": "never", "exhaustion": 0.1,
                        "effects": "burning", "death_message_type": "fall_variants"}"#,
                ),
            ],
        );
        let out = dir.join("out");
        let report = carry_alone(&jar, &out).unwrap();
        let read = |name: &str| -> Value {
            let file = out.join(format!("carry/data/example/damage_type/{name}.json"));
            serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
        };
        assert_eq!(read("melt")["death_message_type"], "default");
        assert_eq!(read("melt")["effects"], "hurt");
        assert_eq!(read("drop")["death_message_type"], "fall_variants");
        assert_eq!(read("drop")["effects"], "burning");
        assert_eq!(
            report.damage_types_defaulted.keys().collect::<Vec<_>>(),
            ["death_message_type example:melt", "effects example:pinch"]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// 26.3 reads every context-aware predicate of a criterion as one loot
    /// condition; 1.21.1's list of conditions and its bare entity predicate
    /// stop the advancement load.
    #[test]
    fn advancement_predicates_become_one_condition() {
        let mut a = json!({"criteria": {
            "sleep": {"trigger": "minecraft:slept_in_bed", "conditions": {"player": [
                {"condition": "minecraft:entity_properties", "entity": "this",
                    "predicate": {"location": {"dimension": "m:sky"}}}]}},
            "tame": {"trigger": "minecraft:tame_animal",
                "conditions": {"entity": {"type": "minecraft:wolf"}}},
            "place": {"trigger": "minecraft:placed_block", "conditions": {"location": [
                {"condition": "minecraft:random_chance", "chance": 0.5},
                {"condition": "minecraft:survives_explosion"}]}},
            "strike": {"trigger": "minecraft:channeled_lightning", "conditions": {"victims": [
                [{"condition": "minecraft:entity_properties", "entity": "this",
                    "predicate": {"type": "minecraft:creeper"}}]]}},
            "chain": {"trigger": "minecraft:inventory_changed",
                "conditions": {"items": [{"items": "minecraft:chain"}]}}}});
        assert!(upgrade_advancement(&mut a));
        let entity = |predicate: Value| json!({"type": "minecraft:entity_properties", "entity": "this", "predicate": predicate});
        let c = &a["criteria"];
        assert_eq!(
            c["sleep"]["conditions"]["player"],
            entity(json!({"minecraft:location": {"dimension": "m:sky"}}))
        );
        assert_eq!(
            c["tame"]["conditions"]["entity"],
            entity(json!({"minecraft:entity_type": "minecraft:wolf"}))
        );
        assert_eq!(
            c["place"]["conditions"]["location"],
            json!({"type": "minecraft:all_of", "terms": [
                {"type": "minecraft:random_chance", "chance": 0.5},
                {"type": "minecraft:survives_explosion"}]})
        );
        assert_eq!(
            c["strike"]["conditions"]["victims"],
            json!([entity(
                json!({"minecraft:entity_type": "minecraft:creeper"})
            )])
        );
        assert_eq!(
            c["chain"]["conditions"]["items"],
            json!([{"items": "minecraft:iron_chain"}])
        );
        // Already 26.3's: unchanged.
        assert!(!upgrade_advancement(&mut a));
        // A single condition stays one on the next pass, not an entity type of its name.
        let mut chance = json!({"criteria": {"luck": {"trigger": "minecraft:tick",
            "conditions": {"player": [{"condition": "minecraft:random_chance", "chance": 0.5}]}}}});
        assert!(upgrade_advancement(&mut chance));
        assert!(!upgrade_advancement(&mut chance));
        assert_eq!(
            chance["criteria"]["luck"]["conditions"]["player"],
            json!({"type": "minecraft:random_chance", "chance": 0.5})
        );
    }

    /// 26.3 has no `minecraft:reference`: the condition is the predicate's id.
    /// A kind without a namespace is vanilla's, and upgraded as vanilla's.
    #[test]
    fn reference_conditions_become_ids_and_bare_kinds_vanillas() {
        let mut p = json!({"condition": "minecraft:inverted",
            "term": {"condition": "minecraft:reference", "name": "m:is_night"}});
        upgrade_predicate(&mut p);
        assert_eq!(
            p,
            json!({"type": "minecraft:inverted", "term": "m:is_night"})
        );
        let mut bare = json!({"condition": "entity_properties", "entity": "this",
            "predicate": {"type": "minecraft:zombie"}});
        upgrade_predicate(&mut bare);
        assert_eq!(
            bare,
            json!({"type": "minecraft:entity_properties", "entity": "this",
                "predicate": {"minecraft:entity_type": "minecraft:zombie"}})
        );
    }

    #[test]
    fn enter_block_criteria_name_their_blocks() {
        let mut a = json!({"criteria": {
            "dive": {"trigger": "minecraft:enter_block",
                "conditions": {"block": "m:giant_lily_pad"}},
            "swim": {"trigger": "minecraft:enter_block",
                "conditions": {"blocks": ["minecraft:water"]}},
            "has": {"trigger": "minecraft:recipe_unlocked",
                "conditions": {"recipe": "m:boat"}}}});
        assert!(upgrade_advancement(&mut a));
        assert_eq!(
            a["criteria"]["dive"]["conditions"],
            json!({"blocks": "m:giant_lily_pad"})
        );
        assert_eq!(
            a["criteria"]["swim"]["conditions"],
            json!({"blocks": ["minecraft:water"]})
        );
        assert_eq!(
            a["criteria"]["has"]["conditions"],
            json!({"recipe": "m:boat"})
        );
        // Already 26.3's: unchanged.
        assert!(!upgrade_advancement(&mut a));
        assert!(!upgrade_advancement(&mut json!({"parent": "m:root"})));
    }

    #[test]
    fn upgrades_ingredients() {
        let mut r = json!({"type": "minecraft:crafting_shaped", "pattern": ["##"],
            "key": {"#": {"item": "gem:gem"}, "s": {"tag": "c:rods/wooden"}},
            "result": {"id": "gem:gem_block", "count": 1}});
        assert!(upgrade_recipe(&mut r));
        assert_eq!(r["key"], json!({"#": "gem:gem", "s": "#c:rods/wooden"}));
        let mut custom = json!({"type": "gem:infuse", "ingredient": {"item": "gem:gem"}});
        assert!(!upgrade_recipe(&mut custom));
        let mut tag_list = json!({"type": "minecraft:smelting",
            "ingredient": [{"tag": "c:ores"}, {"item": "gem:gem"}]});
        assert!(!upgrade_recipe(&mut tag_list));
    }

    /// NeoForge's ingredients made of others keep their kind; what they are made of is upgraded.
    #[test]
    fn upgrades_what_combined_ingredients_are_made_of() {
        let old = |tag: &str| json!({"tag": tag});
        assert_eq!(
            ingredient(&json!({"type": "neoforge:intersection",
                "children": [old("c:glass_blocks"), old("c:dyed/lime")]})),
            Some(json!({"type": "neoforge:intersection",
                "children": ["#c:glass_blocks", "#c:dyed/lime"]}))
        );
        assert_eq!(
            ingredient(
                &json!({"type": "neoforge:difference", "base": old("c:gems"),
                "subtracted": {"type": "neoforge:compound",
                    "children": [{"item": "gem:gem"}, [{"item": "gem:a"}, {"item": "gem:b"}]]}})
            ),
            Some(json!({"type": "neoforge:difference", "base": "#c:gems",
                "subtracted": {"type": "neoforge:compound",
                    "children": ["gem:gem", ["gem:a", "gem:b"]]}}))
        );
        // Only what the game reads counts: `ingredients` is the older name of `children`.
        assert_eq!(
            ingredient(
                &json!({"type": "neoforge:compound", "children": [{"item": "gem:gem"}],
                "ingredients": [{"type": "gem:any"}]})
            ),
            Some(json!({"type": "neoforge:compound", "children": ["gem:gem"],
                "ingredients": [{"type": "gem:any"}]}))
        );
        // A part with no 26.3 form, or a kind of the mod's own, still leaves the recipe alone.
        assert_eq!(
            ingredient(&json!({"type": "neoforge:compound", "children": [{"type": "gem:any"}]})),
            None
        );
        assert_eq!(
            ingredient(&json!({"type": "gem:both", "children": [old("c:gems")]})),
            None
        );
    }

    /// An item inside a combined ingredient is one the recipe takes.
    #[test]
    fn a_combined_ingredient_names_its_items() {
        let recipe = json!({"type": "minecraft:crafting_shaped", "key": {
            "a": {"type": "neoforge:difference", "base": "gem:gem", "subtracted": "gem:dull"},
            "b": {"type": "neoforge:compound", "children": ["#c:gems", {"item": "gem:old"}],
                "ingredients": ["gem:unread"]}}});
        let mut named = recipe_ingredients(&recipe);
        named.sort_unstable();
        assert_eq!(named, ["gem:dull", "gem:gem", "gem:old"]);
    }

    /// A recipe already in 26.3's form, as a mod made for 26.3 writes it, is
    /// kept as it is and counted as one that loads: its list of items too.
    #[test]
    fn a_recipe_already_in_26_3_form_is_kept() {
        let list = json!(["minecraft:coal", "minecraft:charcoal"]);
        assert_eq!(ingredient(&list), Some(list));
        let mut torch = json!({"type": "minecraft:crafting_shaped", "pattern": ["X", "#"],
            "key": {"#": "minecraft:stick", "X": ["minecraft:coal", "minecraft:charcoal"]},
            "result": {"id": "m:torch", "count": 4}});
        let before = torch.clone();
        assert!(upgrade_recipe(&mut torch));
        assert_eq!(torch, before);
        // A tag still can't be in a list.
        assert_eq!(ingredient(&json!(["#c:coal", "minecraft:charcoal"])), None);
    }

    /// A nested reference to 1.21.1's built-in empty table becomes an empty
    /// entry, with its weight.
    #[test]
    fn the_empty_loot_table_becomes_an_empty_entry() {
        let mut table = json!({"pools": [{"rolls": 1.0, "entries": [
            {"type": "minecraft:loot_table", "value": "minecraft:empty", "weight": 3},
            {"type": "minecraft:loot_table", "value": "m:other"}]}]});
        upgrade_loot(&mut table);
        assert_eq!(
            table["pools"][0]["entries"],
            json!([{"type": "minecraft:empty", "weight": 3},
                {"type": "minecraft:loot_table", "value": "m:other"}])
        );
    }

    /// 26.3 names a tag entry's tag in `items`, and refuses to open a world over a table still
    /// using `name`. An item entry keeps its `name`, and custom data is the mod's own.
    #[test]
    fn loot_tag_entries_name_their_tag_in_items() {
        let mut table = json!({"pools": [{"rolls": 1.0, "entries": [
            {"type": "minecraft:tag", "name": "m:gems", "expand": true, "weight": 3},
            {"type": "minecraft:alternatives", "children": [
                {"type": "minecraft:group", "children": [
                    {"type": "tag", "name": "m:gems", "expand": false}]},
                {"type": "minecraft:item", "name": "m:bag", "functions": [
                    {"function": "minecraft:set_contents", "component": "minecraft:container",
                        "entries": [{"type": "minecraft:tag", "name": "c:ingots", "expand": true}]},
                    {"function": "minecraft:set_components", "components": {
                        "minecraft:custom_data": {"pools": [{"entries": [{"type": "tag", "name": "quest_key"}]}]}}},
                    {"function": "minecraft:set_custom_data",
                        "tag": {"pools": [{"entries": [{"type": "minecraft:tag", "name": "m:marker"}]}]}}]}]},
            {"type": "minecraft:loot_table", "value": {"pools": [{"rolls": 1.0, "entries": [
                {"type": "minecraft:tag", "name": "m:gems", "expand": true}]}]}}]}]});
        upgrade_loot(&mut table);
        assert_eq!(
            table["pools"][0]["entries"],
            json!([{"type": "minecraft:tag", "items": "#m:gems", "expand": true, "weight": 3},
                {"type": "minecraft:alternatives", "children": [
                    {"type": "minecraft:group", "children": [
                        {"type": "tag", "items": "#m:gems", "expand": false}]},
                    {"type": "minecraft:item", "name": "m:bag", "modifier": [
                        {"type": "minecraft:set_contents", "component": "minecraft:container",
                            "entries": [{"type": "minecraft:tag", "items": "#c:ingots", "expand": true}]},
                        {"type": "minecraft:set_components", "components": {
                            "minecraft:custom_data": {"pools": [{"entries": [{"type": "tag", "name": "quest_key"}]}]}}},
                        {"type": "minecraft:set_custom_data",
                            "tag": {"pools": [{"entries": [{"type": "minecraft:tag", "name": "m:marker"}]}]}}]}]},
                {"type": "minecraft:loot_table", "value": {"pools": [{"rolls": 1.0, "entries": [
                    {"type": "minecraft:tag", "items": "#m:gems", "expand": true}]}]}}])
        );
        let done = table.clone();
        upgrade_loot(&mut table);
        assert_eq!(table, done, "a table already in 26.3's shape is left alone");
    }

    /// 26.3 has neither `block_state_property` nor a `reference` function, and refuses to open a
    /// world over a table naming one; a `sequence` keeps its steps in `functions`.
    #[test]
    fn loot_names_26_3_dropped_are_rewritten() {
        let state = |old: bool| {
            if old {
                json!({"condition": "block_state_property", "block": "m:crop", "properties": {"age": {"min": "3"}}})
            } else {
                json!({"type": "minecraft:match_block", "blocks": "m:crop", "state": {"age": {"min": "3"}}})
            }
        };
        let mut table = json!({"pools": [{"rolls": 1.0, "entries": [],
            "conditions": [{"condition": "minecraft:inverted", "term": state(true)}]},
            {"rolls": 1.0, "entries": [],
            "conditions": [{"condition": "minecraft:any_of", "terms": [state(true),
                {"condition": "minecraft:block_state_property", "block": "m:crop"}]}]}],
            "functions": [{"function": "minecraft:reference", "name": "m:double_it"},
                {"function": "reference", "name": "m:bare"},
                {"function": "minecraft:sequence", "functions": [
                    {"function": "minecraft:reference", "name": "m:inner"},
                    {"function": "minecraft:set_count", "count": 2.0, "conditions": [state(true)]}]}]});
        upgrade_loot(&mut table);
        assert_eq!(
            table["pools"][0]["condition"],
            json!({"type": "minecraft:inverted", "term": state(false)})
        );
        assert_eq!(
            table["pools"][1]["condition"]["terms"],
            json!([state(false), {"type": "minecraft:match_block", "blocks": "m:crop"}])
        );
        assert_eq!(
            table["modifier"],
            json!(["m:double_it", "m:bare", {"type": "minecraft:sequence", "functions": ["m:inner",
                {"type": "minecraft:set_count", "count": 2.0, "condition": state(false)}]}])
        );
        let done = table.clone();
        upgrade_loot(&mut table);
        assert_eq!(table, done, "a table already in 26.3's shape is left alone");
        // A conditional reference has no 26.3 form as a bare id: its condition must not be lost.
        let mut conditional = json!({"functions": [{"function": "minecraft:reference", "name": "m:x",
            "conditions": [{"condition": "minecraft:survives_explosion"}]}]});
        upgrade_loot(&mut conditional);
        assert_eq!(
            conditional["modifier"][0]["condition"],
            json!({"type": "minecraft:survives_explosion"})
        );
    }

    #[test]
    fn upgrades_loot_tables() {
        let mut slab = json!({"type": "minecraft:block", "pools": [{"rolls": 1.0, "entries": [{
            "type": "minecraft:item", "name": "m:slab",
            "functions": [{"function": "minecraft:set_count", "count": 2.0, "add": false,
                "conditions": [{"condition": "minecraft:block_state_property", "block": "m:slab",
                    "properties": {"type": "double"}}]},
                {"function": "minecraft:explosion_decay"}]}]}]});
        upgrade_loot(&mut slab);
        assert_eq!(
            slab["pools"][0]["entries"][0]["modifier"][0],
            json!({"type": "minecraft:set_count", "count": 2.0, "add": false,
                "condition": {"type": "minecraft:match_block", "blocks": "m:slab",
                    "state": {"type": "double"}}})
        );
        let silk = json!({"condition": "minecraft:match_tool", "predicate": {"predicates": {
            "minecraft:enchantments": [{"enchantments": "minecraft:silk_touch", "levels": {"min": 1}}]}}});
        let shears = json!({"condition": "minecraft:match_tool", "predicate": {"items": "minecraft:shears"}});
        let mut glass = json!({"pools": [{"conditions": [silk.clone()], "entries": []},
            {"conditions": [{"condition": "minecraft:any_of", "terms": [silk, shears]},
                {"condition": "minecraft:survives_explosion"}], "entries": []}]});
        upgrade_loot(&mut glass);
        assert_eq!(
            glass["pools"][0]["condition"],
            "minecraft:tool/can_silk_touch"
        );
        assert_eq!(
            glass["pools"][1]["condition"],
            json!({"type": "minecraft:all_of", "terms": [
                {"type": "minecraft:any_of", "terms": ["minecraft:tool/can_silk_touch", "minecraft:tool/can_shear"]},
                {"type": "minecraft:survives_explosion"}]})
        );
        // A loot table already in 26.3's shape stays as it is.
        let mut new = glass.clone();
        upgrade_loot(&mut new);
        assert_eq!(new, glass);
    }

    /// Entity predicates in 26.3's keys, as its own tables write them; the
    /// 1.21 shape never matched in the game's loot code.
    #[test]
    fn entity_predicates_get_26_3_keys() {
        let mut t = json!({"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "m:hide",
        "functions": [{"function": "minecraft:furnace_smelt", "conditions": [{
            "condition": "minecraft:entity_properties", "entity": "this",
            "predicate": {"flags": {"is_on_fire": true}}}]}],
        "conditions": [
            {"condition": "minecraft:entity_properties", "entity": "this",
                "predicate": {"type": "minecraft:cow", "vehicle": {"type": "#minecraft:boats"},
                    "type_specific": {"type": "minecraft:frog", "variant": "minecraft:warm"}}},
            {"condition": "minecraft:damage_source_properties", "predicate": {
                "source_entity": {"type": "minecraft:player", "equipment": {"mainhand": {"items": "minecraft:shears"}}},
                "is_direct": true}},
            {"condition": "minecraft:entity_properties", "entity": "attacker",
                "predicate": {"type_specific": {"type": "minecraft:slime", "size": {"min": 2}}}},
            {"condition": "minecraft:entity_properties", "entity": "this",
                "predicate": {"type_specific": {"type": "sheep", "sheared": false, "color": "black"}}}
        ]}]}]});
        upgrade_loot(&mut t);
        let e = &t["pools"][0]["entries"][0];
        assert_eq!(
            e["modifier"][0]["condition"]["predicate"],
            json!({"minecraft:flags": {"is_on_fire": true}})
        );
        let c = &e["condition"]["terms"];
        assert_eq!(
            c[0]["predicate"],
            json!({"minecraft:entity_type": "minecraft:cow",
                "minecraft:vehicle": {"minecraft:entity_type": "#minecraft:boats"},
                "minecraft:components": {"minecraft:frog/variant": "minecraft:warm"}})
        );
        assert_eq!(
            c[1]["predicate"],
            json!({"source_entity": {"minecraft:entity_type": "minecraft:player",
                "minecraft:equipment": {"mainhand": {"items": "minecraft:shears"}}}, "is_direct": true})
        );
        assert_eq!(
            c[2]["predicate"],
            json!({"minecraft:type_specific/cube_mob": {"size": {"min": 2}}})
        );
        assert_eq!(
            c[3]["predicate"],
            json!({"minecraft:type_specific/sheep": {"sheared": false},
                "minecraft:components": {"minecraft:sheep/color": "black"}})
        );
        // Already 26.3's shape: unchanged.
        let again = t.clone();
        upgrade_loot(&mut t);
        assert_eq!(t, again);
    }

    #[test]
    fn types_bare_number_ranges() {
        // When Dungeons Arise's and Structory's chests: rolls and counts as
        // bare ranges, nested in each other or in a binomial.
        let mut chest = json!({"pools": [{"rolls": {"min": 1, "max": 2}, "bonus_rolls": 0,
            "entries": [{"type": "minecraft:item", "name": "minecraft:cod", "functions": [
                {"function": "minecraft:set_count", "count": {"min": 3, "max": {"min": 5, "max": 7}}},
                {"function": "minecraft:enchant_with_levels", "levels": {"type": "minecraft:binomial",
                    "n": {"min": 1, "max": 3}, "p": 0.5}},
                {"function": "minecraft:limit_count", "limit": {"min": {"min": 0, "max": 1}, "max": 4}},
                {"function": "minecraft:set_count", "count": 2,
                    "conditions": [{"condition": "minecraft:match_tool",
                        "predicate": {"count": {"min": 1, "max": 3}}}]}]}]}]});
        upgrade_loot(&mut chest);
        let uniform =
            |min: Value, max: Value| json!({"type": "minecraft:uniform", "min": min, "max": max});
        let pool = &chest["pools"][0];
        assert_eq!(pool["rolls"], uniform(json!(1), json!(2)));
        assert_eq!(pool["bonus_rolls"], 0);
        let modifiers = &pool["entries"][0]["modifier"];
        assert_eq!(
            modifiers[0]["count"],
            uniform(json!(3), uniform(json!(5), json!(7)))
        );
        assert_eq!(modifiers[1]["levels"]["n"], uniform(json!(1), json!(3)));
        // A range stays a range; its bounds are providers.
        assert_eq!(
            modifiers[2]["limit"],
            json!({"min": uniform(json!(0), json!(1)), "max": 4})
        );
        // An item predicate's count is a range too.
        assert_eq!(
            modifiers[3]["condition"]["predicate"]["count"],
            json!({"min": 1, "max": 3})
        );
        // Already typed, it stays as it is.
        let mut again = chest.clone();
        upgrade_loot(&mut again);
        assert_eq!(again, chest);
    }

    #[test]
    fn renames_ids_vanilla_renamed() {
        let mut recipe = json!({"type": "minecraft:crafting_shaped", "pattern": ["c"],
            "key": {"c": {"item": "minecraft:chain"}}, "result": {"id": "m:sign", "count": 1}});
        assert!(renamed_ids(&mut recipe));
        assert_eq!(recipe["key"]["c"]["item"], "minecraft:iron_chain");
        let mut rule = json!({"input_predicate": {"predicate_type": "minecraft:block_match",
            "block": "minecraft:chain"}, "output_state": {"id": "minecraft:chain",
            "properties": {"axis": "y"}}});
        assert!(renamed_ids(&mut rule));
        assert_eq!(rule["input_predicate"]["block"], "minecraft:iron_chain");
        assert_eq!(rule["output_state"]["id"], "minecraft:iron_chain");
        // Only whole ids: other blocks and mods' own chains stay.
        let mut other = json!([
            "minecraft:chain_command_block",
            "m:chain",
            "minecraft:iron_chain"
        ]);
        assert!(!renamed_ids(&mut other));
    }

    #[test]
    fn variant_models_are_the_ones_a_base_model_reaches() {
        let overrides = |edges: &[(&str, &str)]| {
            let mut map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for (from, to) in edges {
                map.entry((*from).into()).or_default().insert((*to).into());
            }
            map
        };
        let names = |set: BTreeSet<String>| set.into_iter().collect::<Vec<_>>();
        assert_eq!(
            names(variant_models(&overrides(&[
                ("gem", "glow"),
                ("glow", "bright")
            ]))),
            ["bright", "glow"]
        );
        assert!(variant_models(&overrides(&[("a", "b"), ("b", "a")])).is_empty());
        assert!(variant_models(&BTreeMap::new()).is_empty());
    }

    #[test]
    fn templates_from_blockstate_properties() {
        let door =
            json!({"variants": {"facing=east,half=lower,hinge=left,open=false,powered=false": {}}});
        assert_eq!(
            template("gem_door", &properties(&door)),
            Some("minecraft:oak_door")
        );
        // Models that ignore `powered`: still a door.
        let door = json!({"variants": {"facing=east,half=lower,hinge=left,open=false": {}}});
        assert_eq!(
            template("gem_door", &properties(&door)),
            Some("minecraft:oak_door")
        );
        let trapdoor = json!({"variants": {"facing=east,half=top,open=false": {}}});
        assert_eq!(
            template("gem_trapdoor", &properties(&trapdoor)),
            Some("minecraft:oak_trapdoor")
        );
        let sides = json!({"multipart": [{"when": {"north": "true"}}, {"when": {"east": "true"}},
            {"when": {"south": "true"}}, {"when": {"west": "true"}}]});
        assert_eq!(
            template("gem_pane", &properties(&sides)),
            Some("minecraft:glass_pane")
        );
        assert_eq!(
            template("gem_fence", &properties(&sides)),
            Some("minecraft:oak_fence")
        );
        let fence = json!({"multipart": [{"apply": {}}, {"when": {"north": "true"}, "apply": {}},
            {"when": {"east": "true"}}, {"when": {"south": "true"}}, {"when": {"west": "true"}},
            {"when": {"OR": [{"waterlogged": "true"}]}}]});
        assert_eq!(
            template("gem_fence", &properties(&fence)),
            Some("minecraft:oak_fence")
        );
        assert_eq!(
            template("gem_block", &properties(&json!({"variants": {"": {}}}))),
            Some("minecraft:stone")
        );
        // Walls and vines have the same sides and up; their values tell them apart.
        let wall = json!({"multipart": [{"when": {"up": "true"}},
            {"when": {"north": "low"}}, {"when": {"east": "tall"}},
            {"when": {"south": "low"}}, {"when": {"west": "low"}}]});
        assert_eq!(
            block_template("gem_wall", &wall),
            Some("minecraft:cobblestone_wall")
        );
        let vine = json!({"multipart": [{"when": {"up": "true"}},
            {"when": {"up": "false", "north": "false", "east": "false", "south": "false",
                "west": "false"}}, {"when": {"north": "true"}}]});
        assert_eq!(block_template("gem_vine", &vine), Some("minecraft:vine"));
        let odd = json!({"variants": {"charge=1,mode=fast": {}}});
        assert_eq!(template("gem_core", &properties(&odd)), None);
        // 26.3 calls 1.21.1's chain the iron chain; `minecraft:chain` is no block.
        let chain = json!({"variants": {"waterlogged=false": {}}});
        assert_eq!(
            template("gem_track", &properties(&chain)),
            Some("minecraft:iron_chain")
        );
    }

    /// What the game would refuse in a content mod stays out of the carry, so
    /// the rest of the mod loads: a helper script among the assets, and a block
    /// whose template the game doesn't have.
    #[test]
    fn content_the_game_refuses_stays_out() {
        let dir = temp_dir("refused");
        let jar = dir.join("refused.jar");
        write_jar(
            &jar,
            &[
                (
                    "assets/example/blockstates/track.json",
                    br#"{"variants":{"waterlogged=false":{"model":"example:block/track"}}}"#,
                ),
                (
                    "assets/example/blockstates/stone.json",
                    br#"{"variants":{"":{"model":"example:block/stone"}}}"#,
                ),
                (
                    "assets/example/textures/block/generate_colors.sh",
                    b"#!/bin/sh\nmagick convert a.png b.png\n",
                ),
                ("assets/example/textures/block/stone.png", b"png"),
            ],
        );
        let out = dir.join("work/mods/example");
        let info = crate::jar::JarInfo {
            mod_id: "example".into(),
            ..Default::default()
        };
        let pack = Pack {
            loaded: &|_| true,
            mods: &|_| false,
        };
        let game_has = |b: &str| b != "minecraft:iron_chain";
        let report = carry(&jar, &info, &out, None, &game_has, &pack, &BTreeMap::new()).unwrap();
        let script = "assets/example/textures/block/generate_colors.sh";
        assert!(
            report.unreadable[script].contains("executable"),
            "{:?}",
            report.unreadable
        );
        assert!(!out.join("carry").join(script).exists());
        assert!(
            out.join("carry/assets/example/textures/block/stone.png")
                .exists()
        );
        assert_eq!(report.blocks["stone"], "minecraft:stone");
        assert!(
            report.blocks_unknown["track"].contains("minecraft:iron_chain"),
            "{:?}",
            report.blocks_unknown
        );
        assert!(
            !out.join("carry/data/example/horizon/block/track.json")
                .exists()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A small NeoForge jar carried over is a content mod Horizon loads.
    #[test]
    fn carried_jar_is_a_content_mod() {
        let dir = std::env::temp_dir().join(format!("horizon-port-pack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("gem-1.0.jar");
        let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
        let files: &[(&str, &str)] = &[
            (
                "META-INF/neoforge.mods.toml",
                "license = \"MIT\"\n[[mods]]\nmodId = \"gem\"\nversion = \"1.0\"\ndisplayName = \"Gem\"\n",
            ),
            ("com/example/gem/Gem.class", "not real bytecode"),
            (
                "assets/gem/blockstates/gem_block.json",
                r#"{"variants": {"": {"model": "gem:block/gem_block"}}}"#,
            ),
            (
                "assets/gem/blockstates/gem_door.json",
                r#"{"variants": {"facing=east,half=lower,hinge=left,open=false,powered=false": {"model": "gem:block/gem_door"}}}"#,
            ),
            (
                "assets/gem/blockstates/gem_core.json",
                r#"{"variants": {"charge=1": {"model": "gem:block/gem_core"}}}"#,
            ),
            (
                "assets/gem/models/item/gem.json",
                r#"{"parent": "minecraft:item/generated", "textures": {"layer0": "gem:item/gem"},
                    "overrides": [{"predicate": {"minecraft:trim_type": 0.1}, "model": "gem:item/gem_glowing"}]}"#,
            ),
            // A look the gem's model switches to, not an item of its own.
            (
                "assets/gem/models/item/gem_glowing.json",
                r#"{"parent": "gem:item/gem"}"#,
            ),
            (
                "assets/gem/models/item/gem_block.json",
                r#"{"parent": "gem:block/gem_block"}"#,
            ),
            ("assets/gem/textures/item/gem.png", "png"),
            ("assets/gem/lang/en_us.json", r#"{"item.gem.gem": "Gem"}"#),
            (
                "data/gem/recipe/gem_block.json",
                r####"{"type": "minecraft:crafting_shaped", "pattern": ["###", "###", "###"],
                    "key": {"#": {"item": "gem:gem"}}, "result": {"id": "gem:gem_block", "count": 1}}"####,
            ),
            (
                "data/gem/recipe/infuse.json",
                r#"{"type": "gem:infuse", "ingredient": {"item": "gem:gem"}}"#,
            ),
            (
                "data/gem/loot_table/blocks/gem_block.json",
                r#"{"type": "minecraft:block", "pools": []}"#,
            ),
            (
                "data/minecraft/tags/block/mineable/pickaxe.json",
                r#"{"values": ["gem:gem_block"]}"#,
            ),
            ("data/c/tags/item/gems.json", r#"{"values": ["gem:gem"]}"#),
            (
                "data/gem/lithostitched/worldgen_modifier/houses.json",
                r#"{"type": "lithostitched:add_template_pool_elements",
                    "template_pools": "minecraft:village/plains/houses",
                    "elements": [{"weight": 2, "element": {"element_type": "minecraft:single_pool_element",
                    "location": "gem:hut", "projection": "rigid",
                    "processors": {"processors": [{"processor_type": "lithostitched:block_swap"}]}}}]}"#,
            ),
            (
                "data/minecraft/tags/worldgen/biome/has_structure/village_plains.json",
                r#"{"replace": true, "values": []}"#,
            ),
            // What the game would refuse: vanilla skips these files alone.
            ("assets/gem/lang/ry_UA.json", r#"{"item.gem.gem": "Gem"}"#),
            ("data/gem/tags/item/empty.json", ""),
            (
                "assets/gem/lang/de_de.json",
                "\u{feff}{\"item.gem.gem\": \"Juwel\"}",
            ),
        ];
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();

        let info = crate::jar::read(&jar).unwrap();
        assert_eq!(
            (info.mod_id.as_str(), info.license.as_str()),
            ("gem", "MIT")
        );
        assert_eq!(info.census.classes, 1);
        let out = dir.join("work/mods/gem");
        let report = carry(
            &jar,
            &info,
            &out,
            None,
            &|_| true,
            &Pack {
                loaded: &|_| true,
                mods: &|_| false,
            },
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(report.copied, 16);
        let unreadable: Vec<&str> = report.unreadable.keys().map(String::as_str).collect();
        assert_eq!(
            unreadable,
            [
                "assets/gem/lang/ry_UA.json",
                "data/gem/tags/item/empty.json"
            ]
        );
        assert_eq!(report.outside.len(), 2);
        // A vanilla tag that replaces is kept as it is: the game honours it.
        let replacing: Value = serde_json::from_slice(
            &fs::read(out.join(
                "carry/data/minecraft/tags/worldgen/biome/has_structure/village_plains.json",
            ))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(replacing, json!({"replace": true, "values": []}));
        assert!(!out.join("carry/data/gem/tags/item/empty.json").exists());
        // A byte-order mark is dropped, the file kept.
        assert_eq!(
            fs::read(out.join("carry/assets/gem/lang/de_de.json")).unwrap()[0],
            b'{'
        );
        assert_eq!((report.recipes_upgraded, report.recipes_kept.len()), (1, 1));
        assert_eq!(report.item_definitions_added, 2);
        assert_eq!(report.blocks["gem_door"], "minecraft:oak_door");
        assert_eq!(report.blocks["gem_block"], "minecraft:stone");
        assert_eq!(
            report.blocks_unknown.keys().collect::<Vec<_>>(),
            ["gem_core"]
        );
        assert_eq!(report.items, 1);
        let carried = out.join("carry");
        assert!(!carried.join("com").exists());
        let recipe: Value = serde_json::from_slice(
            &fs::read(carried.join("data/gem/recipe/gem_block.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(recipe["key"]["#"], "gem:gem");
        // A lithostitched pool addition, as a file the game merges, upgraded
        // as the mod's own pools are.
        let added: Value = serde_json::from_slice(
            &fs::read(carried.join("data/gem/worldgen/template_pool/horizon_added/houses.json"))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            added["horizon:add_to"],
            json!(["minecraft:village/plains/houses"])
        );
        assert_eq!(
            added["elements"][0]["element"]["processors"],
            json!({"processors": []})
        );
        assert_eq!(
            report.worldgen_types.added_to["minecraft:village/plains/houses"],
            1
        );

        // Horizon's own reader accepts it: blocks and items declared, files fenced.
        let package = horizon_mod_package::Package::read(&carried).unwrap();
        let content = horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
        let blocks: Vec<&str> = content.blocks.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(blocks, ["gem:gem_block", "gem:gem_door"]);
        assert_eq!(content.items.len(), 1);
        assert_eq!(content.items[0].id, "gem:gem");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A loot table naming an item the carry left out stays outside, wherever it names it;
    /// tables with only declared items, vanilla's items or tags are carried.
    #[test]
    fn loot_tables_naming_an_undeclared_item_stay_outside() {
        let dir = temp_dir("loot-unregistered");
        let jar = dir.join("loot.jar");
        let entry = |name: &str, more: &str| {
            String::from(
                r#"{"type": "minecraft:block", "pools": [{"rolls": 1, "entries": [{"type": "minecraft:alternatives", "children": [{"type": "minecraft:item", "name": "NAME"MORE}]}]}]}"#
            )
            .replace("NAME", name)
            .replace("MORE", more)
        };
        let tool = |items: &str| {
            String::from(
                r#", "conditions": [{"condition": "minecraft:match_tool", "predicate": {"items": ITEMS}}]"#
            )
            .replace("ITEMS", items)
        };
        let set = r#", "functions": [{"function": "minecraft:set_item", "item": "example:ghost"}]"#;
        // Custom data is the mod's own: an `items` in it isn't a predicate's.
        let data = r#", "functions": [{"function": "minecraft:set_components", "components": {"minecraft:custom_data": {"items": "example:ghost"}}}, {"function": "minecraft:set_custom_data", "tag": {"items": "example:ghost"}}]"#;
        let tables = [
            ("dust", entry("example:dust", ""), true),
            ("dirt", entry("minecraft:dirt", ""), true),
            (
                "tagged",
                entry("example:dust", &tool("\"#example:ghost\"")),
                true,
            ),
            ("folder", entry("example:materials/dust", ""), true),
            ("data", entry("example:dust", data), true),
            ("ghost", entry("example:ghost", ""), false),
            ("nested/set", entry("example:dust", set), false),
            (
                "tool",
                entry("example:dust", &tool("\"example:ghost\"")),
                false,
            ),
            (
                "tools",
                entry("example:dust", &tool("[\"example:ghost\"]")),
                false,
            ),
        ]
        .map(|(name, table, kept)| {
            (
                format!("data/example/loot_table/blocks/{name}.json"),
                table,
                kept,
            )
        });
        let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
        let mut files = vec![
            ("assets/example/models/item/dust.json", model),
            ("assets/example/models/item/materials/dust.json", model),
        ];
        files.extend(
            tables
                .iter()
                .map(|(name, table, _)| (name.as_str(), table.as_bytes())),
        );
        write_jar(&jar, &files);
        let out = dir.join("out");
        let report = carry_alone(&jar, &out).unwrap();
        for (name, _, kept) in &tables {
            assert_eq!(out.join("carry").join(name).exists(), *kept, "{name}");
            assert_eq!(out.join("outside").join(name).exists(), !kept, "{name}");
            assert_eq!(
                report.loot_tables_unregistered.contains(name),
                !kept,
                "{name}"
            );
        }
        assert!(report.recipes_unregistered.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A recipe making one of the mod's own liquids isn't one for an item it left out; one making an
    /// undeclared item is, whatever else it makes.
    #[test]
    fn a_recipe_making_a_liquid_is_carried() {
        let dir = temp_dir("liquid-recipe");
        let jar = dir.join("liquid.jar");
        let recipe = |results: &str| {
            format!(
                r#"{{"type": "other:mixing", "ingredients": [{{"item": "example:dust"}}], "results": {results}}}"#
            )
        };
        let gas = recipe(r#"[{"amount": 250, "id": "example:gas"}]"#);
        let both = recipe(r#"[{"amount": 250, "id": "example:gas"}, {"id": "example:dust"}]"#);
        let ghost = recipe(r#"[{"amount": 250, "id": "example:gas"}, {"id": "example:ghost"}]"#);
        // The same id as a liquid and as an item the mod didn't declare.
        let bucket =
            recipe(r#"[{"amount": 250, "id": "example:gas"}, {"count": 1, "id": "example:gas"}]"#);
        // An item's name with an amount is an item still: a liquid has an `id`.
        let item = recipe(r#"[{"amount": 1, "item": "example:ghost"}]"#);
        // A type of the mod's own with a time: a machine only makes items, so the recipe stays one.
        let boil = r#"{"type": "example:boiling", "ingredient": {"item": "example:dust"}, "time": 100, "result": {"amount": 250, "id": "example:gas"}}"#;
        let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
        write_jar(
            &jar,
            &[
                ("assets/example/models/item/dust.json", model),
                ("data/example/recipe/boil.json", boil.as_bytes()),
                ("data/example/recipe/bucket.json", bucket.as_bytes()),
                ("data/example/recipe/gas.json", gas.as_bytes()),
                ("data/example/recipe/both.json", both.as_bytes()),
                ("data/example/recipe/ghost.json", ghost.as_bytes()),
                ("data/example/recipe/item.json", item.as_bytes()),
            ],
        );
        let out = dir.join("out");
        let report = carry_alone(&jar, &out).unwrap();
        assert_eq!((report.machines, report.machine_recipes), (0, 0));
        assert!(report.recipes_kept.contains(&"boil.json".to_owned()));
        assert!(out.join("carry/data/example/recipe/boil.json").exists());
        assert_eq!(
            report.recipes_unregistered,
            ["bucket", "ghost", "item"].map(|name| format!("data/example/recipe/{name}.json"))
        );
        assert!(out.join("carry/data/example/recipe/gas.json").exists());
        assert!(out.join("carry/data/example/recipe/both.json").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A table naming one of the mod's own tables that isn't carried (moved out, unreadable or
    /// not in the jar) goes out too, however long the chain; one naming a carried table, or
    /// another namespace's, stays.
    #[test]
    fn loot_tables_naming_a_table_not_carried_stay_outside() {
        let dir = temp_dir("loot-nested");
        let jar = dir.join("nested.jar");
        let table = |entry: &str| {
            format!(
                r#"{{"type": "minecraft:chest", "pools": [{{"rolls": 1, "entries": [{entry}]}}]}}"#
            )
        };
        let nests = |value: &str| {
            table(&format!(
                r#"{{"type": "minecraft:loot_table", "value": {value}}}"#
            ))
        };
        let dust = |function: &str| {
            table(&format!(
                r#"{{"type": "minecraft:item", "name": "example:dust", "functions": [{function}]}}"#
            ))
        };
        let tables = [
            ("bad", table(r#"{"type": "minecraft:item", "name": "example:ghost"}"#), false),
            ("good", dust(""), true),
            // The names run against the chain, so no walk order moves it in one pass.
            ("a_third", nests(r#""example:chests/b_second""#), false),
            ("b_second", nests(r#""example:chests/c_first""#), false),
            ("c_first", nests(r#""example:bad""#), false),
            ("list", nests(r#"["example:good", "example:bad"]"#), false),
            ("inline", nests(&nests(r#""example:bad""#)), false),
            (
                "container",
                dust(r#"{"type": "minecraft:set_loot_table", "loot_table_id": "example:bad"}"#),
                false,
            ),
            ("nests_broken", nests(r#""example:broken""#), false),
            ("nests_absent", nests(r#""example:absent""#), false),
            ("nests_good", nests(r#""example:good""#), true),
            ("nests_vanilla", nests(r#""minecraft:chests/simple_dungeon""#), true),
            ("cycle", nests(r#""example:chests/cycle""#), true),
            (
                "data",
                dust(r#"{"function": "minecraft:set_custom_data", "tag": {"type": "minecraft:loot_table", "value": "example:bad"}}"#),
                true,
            ),
        ]
        .map(|(name, table, kept)| {
            let folder = if ["bad", "good"].contains(&name) { "" } else { "chests/" };
            (format!("data/example/loot_table/{folder}{name}.json"), table, kept)
        });
        let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
        let mut files = vec![
            ("assets/example/models/item/dust.json", model),
            ("data/example/loot_table/broken.json", b"{"),
        ];
        files.extend(
            tables
                .iter()
                .map(|(name, table, _)| (name.as_str(), table.as_bytes())),
        );
        write_jar(&jar, &files);
        let out = dir.join("out");
        let report = carry_alone(&jar, &out).unwrap();
        for (name, _, kept) in &tables {
            assert_eq!(out.join("carry").join(name).exists(), *kept, "{name}");
            assert_eq!(out.join("outside").join(name).exists(), !kept, "{name}");
            assert_eq!(
                report.loot_tables_unregistered.contains(name),
                !kept,
                "{name}"
            );
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A recipe or loot table naming one of the mod's own data components (a content mod declares
    /// none) is moved out like one naming an undeclared item: the game refuses the whole pack for
    /// it. Vanilla components and another namespace's stay.
    #[test]
    fn own_data_components_move_out() {
        let dir = temp_dir("own-components");
        let jar = dir.join("own-components.jar");
        let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
        let files: [(&str, &[u8], bool); 9] = [
            (
                "data/example/recipe/filled.json",
                br#"{"type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:glass_bottle"], "result": {"id": "example:bottle", "components": {"example:contents": {"amount": 250}}}}"#,
                false,
            ),
            (
                "data/example/recipe/emptied.json",
                br#"{"type": "minecraft:crafting_shapeless", "ingredients": [{"item": "example:bottle", "components": {"!example:contents": {}}}], "result": {"id": "minecraft:glass_bottle"}}"#,
                false,
            ),
            (
                "data/example/recipe/named.json",
                br#"{"type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:glass_bottle"], "result": {"id": "example:bottle", "components": {"minecraft:custom_name": "'Bottle'"}}}"#,
                true,
            ),
            (
                "data/example/recipe/plain.json",
                br#"{"type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:glass_bottle"], "result": {"id": "example:bottle"}}"#,
                true,
            ),
            (
                "data/example/loot_table/blocks/filled.json",
                br#"{"type": "minecraft:block", "pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "example:bottle", "functions": [{"function": "minecraft:set_components", "components": {"example:contents": {"amount": 1}}}]}]}]}"#,
                false,
            ),
            (
                "data/example/recipe/tagged.json",
                br#"{"type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:glass_bottle"], "result": {"id": "example:bottle", "components": {"minecraft:custom_data": {"components": {"example:contents": 1}}}}}"#,
                true,
            ),
            (
                "data/example/loot_table/blocks/tagged.json",
                br#"{"type": "minecraft:block", "pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "example:bottle", "functions": [{"function": "minecraft:set_custom_data", "tag": {"components": {"example:contents": 1}}}]}]}]}"#,
                true,
            ),
            (
                "data/example/loot_table/blocks/sheared.json",
                br#"{"type": "minecraft:block", "pools": [{"rolls": 1, "conditions": [{"condition": "minecraft:entity_properties", "entity": "this", "predicate": {"components": {"example:contents": {}}}}], "entries": [{"type": "minecraft:item", "name": "example:bottle"}]}]}"#,
                false,
            ),
            (
                "data/example/loot_table/blocks/plain.json",
                br#"{"type": "minecraft:block", "pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "example:bottle"}]}]}"#,
                true,
            ),
        ];
        let mut all = vec![("assets/example/models/item/bottle.json", model)];
        all.extend(files.iter().map(|(name, bytes, _)| (*name, *bytes)));
        write_jar(&jar, &all);
        let out = dir.join("out");
        let report = carry_alone(&jar, &out).unwrap();
        for (name, _, kept) in &files {
            assert_eq!(out.join("carry").join(name).exists(), *kept, "{name}");
            assert_eq!(out.join("outside").join(name).exists(), !kept, "{name}");
            let rel = name.to_string();
            let moved = report.recipes_unregistered.contains(&rel)
                || report.loot_tables_unregistered.contains(&rel);
            assert_eq!(moved, !kept, "{name}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A jar version the game can't read (none at all, as a NeoForge `${file.jarVersion}` with no
    /// `Implementation-Version` gives, or one that isn't semver) is written so the game's manifest
    /// reader takes the carried mod, keeping the jar's text; a readable one is kept as it is.
    #[test]
    fn a_jar_version_the_game_cant_read_is_made_readable() {
        let dir = temp_dir("jar-version");
        let jar = dir.join("version.jar");
        let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
        write_jar(&jar, &[("assets/example/models/item/dust.json", model)]);
        for (version, written) in [
            ("", "0.0.0"),
            ("0.22.0A02-1.21.1", "0.22.0+0-22-0A02-1-21-1"),
            ("1.21.1-1.4.2", "1.21.1-1.4.2"),
            ("2.0", "2.0"),
            ("99999999999999999999.0", "0.0.0+99999999999999999999-0"),
        ] {
            let info = crate::jar::JarInfo {
                mod_id: "example".into(),
                version: version.into(),
                ..Default::default()
            };
            let pack = Pack {
                loaded: &|_| true,
                mods: &|_| false,
            };
            let out = dir.join(format!("out-{written}"));
            carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
            let text = fs::read_to_string(out.join("carry/horizon-mod.toml")).unwrap();
            let manifest = horizon_mod_package::Manifest::parse(&text);
            assert!(manifest.is_ok(), "{version:?}: {manifest:?}");
            assert_eq!(manifest.unwrap().version, written, "{version:?}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A mod's own processing recipes become machine declarations the content
    /// loader reads, grouped by recipe type; another mod's type stays out, and a
    /// recipe the game would refuse (an undeclared result) leaves its machine out.
    #[test]
    fn machine_recipes_become_machine_declarations() {
        let dir = temp_dir("machines");
        let jar = dir.join("machines.jar");
        let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
        write_jar(
            &jar,
            &[
                ("assets/example/models/item/crusher.json", model),
                ("assets/example/models/item/dust.json", model),
                (
                    "assets/example/blockstates/crusher.json",
                    br#"{"variants": {"": {"model": "example:block/crusher"}}}"#,
                ),
                (
                    "data/example/recipe/crushing/iron.json",
                    br#"{"type": "example:crushing", "ingredients": [{"item": "example:dust"}], "result": {"id": "example:dust", "count": 2}, "processing_time": 100, "energy": 20}"#,
                ),
                (
                    "data/example/recipe/crushing/gold.json",
                    br#"{"type": "example:crushing", "ingredients": [{"tag": "c:raw_materials"}], "result": {"item": "example:dust"}, "processing_time": 60}"#,
                ),
                (
                    "data/example/recipe/crushing/ghost.json",
                    br#"{"type": "example:crushing", "ingredients": [{"item": "example:dust"}], "result": {"id": "example:ghost"}, "processing_time": 10}"#,
                ),
                (
                    "data/example/recipe/from_ghost.json",
                    br#"{"type": "minecraft:crafting_shapeless", "ingredients": [{"item": "example:ghost"}], "result": {"id": "example:dust"}}"#,
                ),
                (
                    "data/example/recipe/shaped_ghost.json",
                    br##"{"type": "minecraft:crafting_shaped", "pattern": ["#"], "key": {"#": {"item": "example:ghost"}}, "result": {"id": "example:dust"}}"##,
                ),
                (
                    "data/example/recipe/other.json",
                    br#"{"type": "other:crushing", "ingredients": [{"item": "example:dust"}], "result": {"id": "example:dust"}, "time": 10}"#,
                ),
            ],
        );
        let out = dir.join("out");
        let report = carry_alone(&jar, &out).unwrap();
        assert_eq!((report.machines, report.machine_recipes), (1, 2));
        assert_eq!(
            report.recipes_unregistered,
            [
                "data/example/recipe/crushing/ghost.json",
                "data/example/recipe/from_ghost.json",
                "data/example/recipe/shaped_ghost.json",
            ]
        );
        // Converted machine recipes are no longer reported as kept unknown types.
        assert!(
            !report
                .recipes_kept
                .iter()
                .any(|f| f == "crushing/iron.json" || f == "crushing/gold.json")
        );
        assert!(report.recipes_kept.iter().any(|f| f == "other.json"));
        let machine: Value = serde_json::from_slice(
            &fs::read(out.join("carry/data/example/horizon/machine/crushing.json")).unwrap(),
        )
        .unwrap();
        let recipes = machine["recipes"].as_array().unwrap();
        assert_eq!(recipes.len(), 2);
        assert_eq!(recipes[0]["inputs"], json!(["example:dust"]));
        assert_eq!(recipes[0]["time"], 100);
        assert_eq!(recipes[0]["energy"], 20);
        assert_eq!(
            recipes[1]["outputs"],
            json!([{"id": "example:dust", "count": 1}])
        );
        // The content loader reads it as a machine.
        let carried = out.join("carry");
        let package = horizon_mod_package::Package::read(&carried).unwrap();
        let content = horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
        assert_eq!(content.machines.len(), 1);
        assert_eq!(content.machines[0].id, "example:crushing");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Without the oracle every item is a stick: the ones the vanilla armour tags name (directly
    /// or through the mod's own tag) are worn in their slot, one to a stack.
    #[test]
    fn armour_the_vanilla_armour_tags_name_is_worn_in_its_slot() {
        let dir = temp_dir("armor");
        let jar = dir.join("armor.jar");
        let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
        write_jar(
            &jar,
            &[
                ("assets/example/models/item/hat.json", model),
                ("assets/example/models/item/robe.json", model),
                ("assets/example/models/item/gem.json", model),
                (
                    "data/minecraft/tags/item/head_armor.json",
                    br#"{"values": ["example:hat"]}"#,
                ),
                (
                    "data/minecraft/tags/item/chest_armor.json",
                    br##"{"values": ["#example:armors/chest"]}"##,
                ),
                (
                    "data/example/tags/item/armors/chest.json",
                    br#"{"values": [{"id": "example:robe", "required": false}]}"#,
                ),
            ],
        );
        let out = dir.join("work/mods/example");
        carry_alone(&jar, &out).unwrap();
        let decl = |m: &str| -> Value {
            let f = out.join(format!("carry/data/example/horizon/item/{m}.json"));
            serde_json::from_slice(&fs::read(f).unwrap()).unwrap()
        };
        let worn = |slot: &str| {
            json!({"template": "minecraft:stick", "max_stack_size": 1,
                "components": {"minecraft:equippable": {"slot": slot}}})
        };
        let (hat, robe, gem) = (decl("hat"), decl("robe"), decl("gem"));
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(hat, worn("head"));
        assert_eq!(robe, worn("chest"));
        assert_eq!(gem, json!({"template": "minecraft:stick"}));
    }

    /// A mod shipping its files under other names than its id: the
    /// namespaces its own files name are its, compat files for other mods
    /// and a pack mod's namespace stay outside.
    #[test]
    fn claims_the_namespaces_its_files_name() {
        let dir = std::env::temp_dir().join(format!("horizon-port-pack-ns-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("towers-1.0.jar");
        let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
        let files: &[(&str, &str)] = &[
            (
                "META-INF/neoforge.mods.toml",
                "license = \"MIT\"\n[[mods]]\nmodId = \"towers\"\nversion = \"1.0\"\n",
            ),
            // Its tag addition names its structure; the structure names its pool.
            (
                "data/minecraft/tags/worldgen/structure/village.json",
                r#"{"values": ["towers_wg:tower"]}"#,
            ),
            (
                "data/towers_wg/worldgen/structure/tower.json",
                r#"{"type": "minecraft:jigsaw", "start_pool": "kaisyn:tower/start"}"#,
            ),
            ("data/kaisyn/structure/tower.nbt", "nbt"),
            (
                "data/towers_wg/tags/worldgen/biome/has_tower.json",
                r#"{"replace": true, "values": ["minecraft:plains"]}"#,
            ),
            (
                "assets/kaisyn/blockstates/brick.json",
                r#"{"variants": {}}"#,
            ),
            // Compat for a mod outside the pack, named by nothing of its own.
            ("data/wares/loot_table/crate.json", r#"{"pools": []}"#),
            // Tags for a mod outside the pack, named by its own model: no claim.
            (
                "data/create/tags/block/brittle.json",
                r#"{"values": ["kaisyn:brick"]}"#,
            ),
            (
                "assets/kaisyn/models/block/brick.json",
                r#"{"parent": "create:block/casing"}"#,
            ),
            // A pack mod's config naming the mod's sets, and a loader's file.
            (
                "data/cristel/config/towers.json",
                r#"{"sets": ["towers_wg:towns"]}"#,
            ),
            (
                "data/neoforge/loot_modifiers/global.json",
                r#"{"entries": ["towers_wg:x"]}"#,
            ),
        ];
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let info = crate::jar::read(&jar).unwrap();
        let out = dir.join("work/mods/towers");
        let pack = Pack {
            loaded: &|_| true,
            mods: &|m| m == "cristel",
        };
        let report = carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
        assert_eq!(report.namespaces, ["kaisyn", "towers_wg"]);
        assert_eq!(report.worldgen, 2);
        assert_eq!(
            report.outside,
            [
                "data/wares/loot_table/crate.json",
                "data/create/tags/block/brittle.json",
                "data/cristel/config/towers.json",
                "data/neoforge/loot_modifiers/global.json",
            ]
        );
        // No block is declared from another namespace's blockstate.
        assert!(report.blocks.is_empty());
        let carried = out.join("carry");
        let package = horizon_mod_package::Package::read(&carried).unwrap();
        assert_eq!(package.manifest.namespaces, ["kaisyn", "towers_wg"]);
        let content = horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
        assert!(
            content
                .files
                .contains(&"data/kaisyn/structure/tower.nbt".to_owned())
        );
        assert!(content.blocks.is_empty());
        // Its own tag that replaces is the same tag added to.
        let tag: Value = serde_json::from_slice(
            &fs::read(carried.join("data/towers_wg/tags/worldgen/biome/has_tower.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(tag, json!({"values": ["minecraft:plains"]}));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A mod's recipe for its own item, kept in vanilla's namespace or another mod's, is carried under
    /// the mod's id. One for another's item stays outside, as does one whose name the mod already has.
    /// A recipe whose conditions fail isn't carried.
    #[test]
    fn a_recipe_kept_in_another_namespace_is_carried_under_the_mods_own() {
        let dir = temp_dir("foreign-recipe");
        let jar = dir.join("foreign.jar");
        let recipe = |result: &str, more: &str| {
            format!(
                r#"{{"type": "minecraft:crafting_shapeless", "ingredients": [{{"item": "minecraft:dirt"}}], "result": {{"id": "{result}", "count": 1}}{more}}}"#
            )
        };
        let own = recipe("example:dust", "");
        let two = recipe("example:dust", r#", "group": "two""#);
        let stick = recipe("minecraft:stick", "");
        let off = recipe(
            "example:dust",
            r#", "neoforge:conditions": [{"type": "neoforge:false"}]"#,
        );
        let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
        write_jar(
            &jar,
            &[
                ("assets/example/models/item/dust.json", model),
                ("data/minecraft/recipe/a/dust.json", own.as_bytes()),
                ("data/other/recipe/dust_2.json", own.as_bytes()),
                ("data/other/recipe/a/dust.json", two.as_bytes()),
                ("data/minecraft/recipe/stick.json", stick.as_bytes()),
                ("data/example/recipe/taken.json", own.as_bytes()),
                ("data/other/recipe/taken.json", two.as_bytes()),
                ("data/other/recipe/off.json", off.as_bytes()),
                ("data/other/tags/block/brittle.json", br#"{"values": []}"#),
            ],
        );
        let out = dir.join("out");
        let report = carry_alone(&jar, &out).unwrap();
        let moved: Vec<_> = report.recipes_moved.iter().collect();
        let own = |path: &str| format!("data/example/recipe/{path}.json");
        assert_eq!(
            moved,
            [
                (
                    &"data/minecraft/recipe/a/dust.json".to_owned(),
                    &own("a/dust")
                ),
                (&"data/other/recipe/dust_2.json".to_owned(), &own("dust_2")),
            ]
        );
        for path in ["a/dust", "dust_2", "taken"] {
            let text = fs::read_to_string(out.join("carry").join(own(path))).unwrap();
            assert!(!text.contains("two"), "{path}");
        }
        assert!(!out.join("carry").join(own("off")).exists());
        assert_eq!(
            report.outside,
            [
                "data/other/recipe/a/dust.json",
                "data/minecraft/recipe/stick.json",
                "data/other/recipe/taken.json",
                "data/other/recipe/off.json",
                "data/other/tags/block/brittle.json",
            ]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A moved recipe has to be readable under its new name and may not take the place of one of the mod's
    /// own, also when that one comes from a 1.20 folder; and the report names it once.
    #[test]
    fn a_moved_recipe_is_checked_under_its_new_name() {
        for own_first in [true, false] {
            check_moved_recipes(own_first);
        }
    }

    fn check_moved_recipes(own_first: bool) {
        let dir = temp_dir("foreign-recipe-checked");
        let jar = dir.join("foreign.jar");
        let recipe = |result: &str, group: &str| {
            format!(
                r#"{{"type": "minecraft:crafting_shapeless", "group": "{group}", "ingredients": [{{"item": "minecraft:dirt"}}], "result": {{"item": "{result}", "count": 1}}}}"#
            )
        };
        let (own, other) = (
            recipe("example:dust", "own"),
            recipe("example:dust", "other"),
        );
        let ghost = recipe("example:ghost", "other");
        let marked = format!("\u{feff}{other}");
        let commented = format!("// dust from dirt\n{other}");
        let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
        let mut files = vec![
            ("assets/example/models/item/dust.json", model),
            ("data/example/recipes/dust.json", own.as_bytes()),
            ("data/minecraft/recipes/dust.json", other.as_bytes()),
            ("data/minecraft/recipes/BadName.json", other.as_bytes()),
            ("data/minecraft/recipes/ghost.json", ghost.as_bytes()),
            ("data/minecraft/recipes/marked.json", marked.as_bytes()),
            (
                "data/minecraft/recipes/commented.json",
                commented.as_bytes(),
            ),
        ];
        if !own_first {
            files.reverse();
        }
        write_jar(&jar, &files);
        let out = dir.join("out");
        let report = carry_alone(&jar, &out).unwrap();
        let carried = out.join("carry/data/example/recipe");
        let read = |file: &str| -> Value {
            serde_json::from_slice(&fs::read(carried.join(file)).unwrap()).unwrap()
        };
        assert_eq!(read("dust.json")["group"], "own", "own first: {own_first}");
        for file in ["marked.json", "commented.json"] {
            assert_eq!(read(file)["group"], "other", "{file}");
        }
        assert!(!carried.join("BadName.json").exists());
        assert_eq!(
            report.unreadable.keys().collect::<Vec<_>>(),
            ["data/minecraft/recipe/BadName.json"]
        );
        for file in ["BadName.json", "dust.json"] {
            let file = format!("data/minecraft/recipe/{file}");
            assert!(out.join("outside").join(&file).exists(), "{file}");
            assert!(report.outside.contains(&file), "{file}");
        }
        assert_eq!(
            report.recipes_unregistered,
            ["data/example/recipe/ghost.json"]
        );
        assert_eq!(
            report.recipes_moved.keys().collect::<Vec<_>>(),
            [
                "data/minecraft/recipe/commented.json",
                "data/minecraft/recipe/marked.json",
            ]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A biome modifier that names its biomes by the loader's convention tags
    /// (`#c:is_overworld`) brings those tags along, as a structure does: the
    /// game has no loader to supply them and skips a modifier whose tag it
    /// doesn't know, so the mod's ores never generate.
    #[test]
    fn biome_modifiers_bring_the_convention_tags_they_name() {
        let dir = temp_dir("modifier-conventions");
        let jar = dir.join("ores.jar");
        write_jar(
            &jar,
            &[
                (
                    "data/example/neoforge/biome_modifier/tin.json",
                    br##"{"type": "neoforge:add_features", "biomes": "#c:is_overworld",
                        "features": "example:tin_ore", "step": "underground_ores"}"##,
                ),
                (
                    "data/example/forge/biome_modifier/nether_tin.json",
                    br##"{"type": "forge:add_features", "biomes": "#c:is_nether",
                        "features": "example:nether_tin_ore", "step": "underground_ores"}"##,
                ),
            ],
        );
        let biomes = BTreeMap::from([
            (
                "is_overworld".to_owned(),
                json!({"values": ["minecraft:plains"]}),
            ),
            (
                "is_nether".to_owned(),
                json!({"values": ["minecraft:nether_wastes"]}),
            ),
            (
                "is_end".to_owned(),
                json!({"values": ["minecraft:the_end"]}),
            ),
        ]);
        let conventions = BTreeMap::from([("worldgen/biome".to_owned(), biomes)]);
        let info = crate::jar::JarInfo {
            mod_id: "example".into(),
            ..Default::default()
        };
        let pack = Pack {
            loaded: &|_| true,
            mods: &|_| false,
        };
        let out = dir.join("out");
        let report = carry(&jar, &info, &out, None, &|_| true, &pack, &conventions).unwrap();
        let tags = out.join("carry/data/c/tags/worldgen/biome");
        let tag = |t: &str| -> Value {
            serde_json::from_slice(&fs::read(tags.join(format!("{t}.json"))).unwrap()).unwrap()
        };
        assert_eq!(tag("is_overworld"), json!({"values": ["minecraft:plains"]}));
        assert_eq!(
            tag("is_nether"),
            json!({"values": ["minecraft:nether_wastes"]})
        );
        assert!(!tags.join("is_end.json").exists());
        assert_eq!(report.convention_biome_tags, 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Recipes, and the mod's own item tags, that name the loader's own convention item tags
    /// (`#c:dusts/redstone`, whose members are vanilla's) bring them along with the tags they
    /// include, since the game has no loader to supply them; a tag the mod holds itself gets the
    /// loader's members added, as NeoForge merges them, unless it replaces. Renamed vanilla ids
    /// are 26.3's.
    #[test]
    fn recipes_bring_the_loader_convention_item_tags_they_name() {
        let dir = temp_dir("item-conventions");
        let jar = dir.join("machines.jar");
        write_jar(
            &jar,
            &[
                (
                    "data/example/recipe/press.json",
                    br##"{"type": "minecraft:crafting_shapeless", "ingredients": ["#c:dusts",
                        "#c:ingots/copper", "#c:chains", "#c:gems/diamond", "#c:rods/wooden",
                        "#c:conductive"], "result": {"id": "example:press"}}"##,
                ),
                (
                    "data/c/tags/item/conductive.json",
                    br##"{"values": ["example:wire", "#c:nuggets/copper"]}"##,
                ),
                (
                    "data/c/tags/item/ingots/copper.json",
                    br##"{"values": ["example:copper_ingot"]}"##,
                ),
                (
                    "data/c/tags/item/gems/diamond.json",
                    br##"{"replace": true, "values": ["example:diamond"]}"##,
                ),
                (
                    "data/c/tags/item/rods/wooden.json",
                    br##"["example:stick"]"##,
                ),
            ],
        );
        let items = BTreeMap::from([
            (
                "dusts".to_owned(),
                json!({"values": ["#c:dusts/redstone", "#c:dusts/glowstone"]}),
            ),
            (
                "dusts/redstone".to_owned(),
                json!({"values": ["minecraft:redstone"]}),
            ),
            (
                "dusts/glowstone".to_owned(),
                json!({"values": ["minecraft:glowstone_dust"]}),
            ),
            (
                "ingots/copper".to_owned(),
                json!({"values": ["minecraft:copper_ingot"]}),
            ),
            ("chains".to_owned(), json!({"values": ["minecraft:chain"]})),
            (
                "rods/wooden".to_owned(),
                json!({"values": ["minecraft:stick"]}),
            ),
            (
                "gems/diamond".to_owned(),
                json!({"values": ["minecraft:diamond"]}),
            ),
            (
                "storage_blocks/redstone".to_owned(),
                json!({"values": ["minecraft:redstone_block"]}),
            ),
            (
                "nuggets".to_owned(),
                json!({"values": ["#c:nuggets/copper"]}),
            ),
            (
                "nuggets/copper".to_owned(),
                json!({"values": ["minecraft:copper_nugget"]}),
            ),
        ]);
        let conventions = BTreeMap::from([("item".to_owned(), items)]);
        let info = crate::jar::JarInfo {
            mod_id: "example".into(),
            ..Default::default()
        };
        let pack = Pack {
            loaded: &|_| true,
            mods: &|_| false,
        };
        let out = dir.join("out");
        let report = carry(&jar, &info, &out, None, &|_| true, &pack, &conventions).unwrap();
        let tags = out.join("carry/data/c/tags/item");
        let tag = |t: &str| -> Value {
            serde_json::from_slice(&fs::read(tags.join(format!("{t}.json"))).unwrap()).unwrap()
        };
        assert_eq!(
            tag("dusts"),
            json!({"values": ["#c:dusts/redstone", "#c:dusts/glowstone"]})
        );
        assert_eq!(
            tag("dusts/redstone"),
            json!({"values": ["minecraft:redstone"]})
        );
        assert_eq!(
            tag("dusts/glowstone"),
            json!({"values": ["minecraft:glowstone_dust"]})
        );
        assert_eq!(
            tag("ingots/copper"),
            json!({"values": ["example:copper_ingot", "minecraft:copper_ingot"]}),
            "the mod's own members, then the loader's"
        );
        assert_eq!(tag("chains"), json!({"values": ["minecraft:iron_chain"]}));
        assert_eq!(
            fs::read(tags.join("rods/wooden.json")).unwrap(),
            br##"["example:stick"]"##,
            "a file that isn't a tag object is the mod's as shipped"
        );
        assert_eq!(
            tag("gems/diamond"),
            json!({"replace": true, "values": ["example:diamond"]}),
            "a replacing tag is the mod's alone"
        );
        assert_eq!(
            tag("nuggets/copper"),
            json!({"values": ["minecraft:copper_nugget"]}),
            "included by the mod's own c:conductive"
        );
        assert!(
            !tags.join("storage_blocks/redstone.json").exists(),
            "named by no recipe"
        );
        assert!(
            !tags.join("nuggets.json").exists(),
            "named by no recipe or tag"
        );
        assert_eq!(report.convention_item_tags, 6);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Overrides make looks of the mod's own models only, and never of an item it registers.
    #[test]
    fn override_targets_lose_their_definition_only_when_they_are_looks() {
        let dir =
            std::env::temp_dir().join(format!("horizon-port-pack-looks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("gem-1.0.jar");
        let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
        for (name, text) in [
            (
                "META-INF/neoforge.mods.toml",
                "license = \"MIT\"\n[[mods]]\nmodId = \"gem\"\nversion = \"1.0\"\n",
            ),
            (
                "assets/gem/models/item/gem.json",
                r#"{"overrides": [{"model": "gem:item/look"}, {"model": "gem:item/shard"},
                    {"model": "minecraft:item/vanilla_named"}, {"model": "item/unqualified"},
                    {"model": "other:item/foreign"}]}"#,
            ),
            ("assets/gem/models/item/look.json", "{}"),
            ("assets/gem/models/item/shard.json", "{}"),
            ("assets/gem/models/item/vanilla_named.json", "{}"),
            ("assets/gem/models/item/unqualified.json", "{}"),
            ("assets/gem/models/item/foreign.json", "{}"),
            (
                "assets/gem/models/item/left.json",
                r#"{"overrides": [{"model": "gem:item/right"}]}"#,
            ),
            (
                "assets/gem/models/item/right.json",
                r#"{"overrides": [{"model": "gem:item/left"}]}"#,
            ),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let info = crate::jar::read(&jar).unwrap();
        let pack = Pack {
            loaded: &|_| true,
            mods: &|_| false,
        };
        let facts: Facts = serde_json::from_value(json!({"blocks": {}, "items": {
            "gem:shard": {"class": "net.minecraft.world.item.Item", "max_stack_size": 64, "rarity": "common"}}}))
        .unwrap();
        let defined = |out: &Path, m: &str| {
            out.join(format!("carry/assets/gem/items/{m}.json"))
                .exists()
        };
        let out = dir.join("with-facts");
        carry(
            &jar,
            &info,
            &out,
            Some(&facts),
            &|_| true,
            &pack,
            &BTreeMap::new(),
        )
        .unwrap();
        assert!(!defined(&out, "look"));
        for m in [
            "gem",
            "shard",
            "vanilla_named",
            "unqualified",
            "foreign",
            "left",
            "right",
        ] {
            assert!(defined(&out, m), "{m}");
        }
        let out = dir.join("no-facts");
        carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
        assert!(!defined(&out, "look"));
        assert!(!defined(&out, "shard"));
        assert!(defined(&out, "left") && defined(&out, "right"));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A recipe left in 1.20's `recipes/` folder is carried under 1.21's name, but not where the
    /// oracle ran the mod and the real game never read it.
    #[test]
    fn a_recipe_in_the_old_folder_is_left_out_when_the_oracle_never_loaded_it() {
        let dir = temp_dir("old-recipe-folder");
        let jar = dir.join("bench.jar");
        let recipe = br##"{"type": "minecraft:crafting_shapeless", "ingredients": [{"item": "minecraft:stick"}], "result": {"id": "minecraft:stone", "count": 1}}"##;
        write_jar(&jar, &[("data/example/recipes/saw.json", recipe)]);
        let info = crate::jar::JarInfo {
            mod_id: "example".into(),
            ..Default::default()
        };
        let pack = Pack {
            loaded: &|_| true,
            mods: &|_| false,
        };
        let carried = |facts: Option<Value>| {
            let facts: Option<Facts> = facts.map(|f| serde_json::from_value(f).unwrap());
            let out = dir.join("out");
            let conventions = BTreeMap::new();
            let report = carry(
                &jar,
                &info,
                &out,
                facts.as_ref(),
                &|_| true,
                &pack,
                &conventions,
            );
            let kept = out.join("carry/data/example/recipe/saw.json").exists();
            assert_eq!(report.unwrap().recipes_off.is_empty(), kept);
            kept
        };
        assert!(carried(None));
        // The namespace may have recipes only, with no block or item of its own.
        let facts = |namespace: &str, recipes: Value| json!({"namespaces": [namespace], "blocks": {}, "items": {}, "recipes": recipes});
        assert!(!carried(Some(facts("example", json!({})))));
        assert!(!carried(Some(facts("example", json!({"other:saw": {}})))));
        assert!(carried(Some(facts("example", json!({"example:saw": {}})))));
        // Facts of another mod, and facts that don't list recipes, say nothing about this one.
        assert!(carried(Some(facts("other", json!({})))));
        assert!(carried(Some(
            json!({"namespaces": ["example"], "blocks": {}, "items": {}})
        )));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// 26.3's NeoForge has one `condition` in a global loot modifier, where 1.21.1 had a
    /// `conditions` list, and the game leaves a file with the list out.
    #[test]
    fn loot_modifiers_get_one_condition() {
        let dir = temp_dir("loot-modifiers");
        let jar = dir.join("example.jar");
        let one = br#"{"type": "neoforge:add_table", "table": "example:seeds", "conditions": [
            {"condition": "neoforge:loot_table_id", "loot_table_id": "minecraft:blocks/short_grass"}]}"#;
        let two = br#"{"type": "neoforge:add_table", "table": "example:seeds", "conditions": [
            {"condition": "neoforge:loot_table_id", "loot_table_id": "minecraft:blocks/short_grass"},
            {"condition": "minecraft:random_chance", "chance": 0.5}]}"#;
        // A mod's own type is read by its own code: it stays as it was.
        let custom = br#"{"type": "example:swap", "conditions": [
            {"condition": "minecraft:random_chance", "chance": 0.5}]}"#;
        // `conditions` that is no list: the game must see it and refuse the file. Without the
        // key the table would be added to every other table.
        let malformed = br#"{"type": "neoforge:add_table", "table": "example:seeds", "conditions":
            {"condition": "neoforge:loot_table_id", "loot_table_id": "minecraft:blocks/short_grass"}}"#;
        let files: [(&str, &[u8]); 4] = [
            ("data/example/loot_modifiers/one.json", one),
            ("data/example/loot_modifiers/two.json", two),
            ("data/example/loot_modifiers/custom.json", custom),
            ("data/example/loot_modifiers/malformed.json", malformed),
        ];
        write_jar(&jar, &files);
        let info = crate::jar::JarInfo {
            mod_id: "example".into(),
            ..Default::default()
        };
        let pack = Pack {
            loaded: &|_| true,
            mods: &|_| false,
        };
        let out = dir.join("out");
        let report = carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
        let read = |name: &str| -> Value {
            let file = out.join("carry/data/example/loot_modifiers").join(name);
            serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
        };
        let grass = json!({"type": "neoforge:loot_table_id",
            "loot_table_id": "minecraft:blocks/short_grass"});
        assert_eq!(
            read("one.json"),
            json!({"type": "neoforge:add_table", "condition": grass, "table": "example:seeds"})
        );
        let chance = json!({"type": "minecraft:random_chance", "chance": 0.5});
        assert_eq!(
            read("two.json"),
            json!({"type": "neoforge:add_table", "table": "example:seeds",
                "condition": {"type": "minecraft:all_of", "terms": [grass, chance]}})
        );
        for (name, unchanged) in [("custom.json", &custom[..]), ("malformed.json", malformed)] {
            let as_it_was: Value = serde_json::from_slice(unchanged).unwrap();
            assert_eq!(read(name), as_it_was, "{name}");
        }
        assert_eq!(report.loot_modifiers_upgraded, 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The oracle's recipes that passed `neoforge:conditions` are upgraded like any vanilla recipe;
    /// recipes absent from the oracle stay outside.
    #[test]
    fn conditional_recipes_are_the_ones_neoforge_loaded() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-port-pack-conditions-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("gem-1.0.jar");
        let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
        let recipe = |flag: &str| {
            json!({"type": "minecraft:stonecutting", "ingredient": {"item": "minecraft:stone"},
                "result": {"id": "minecraft:stone_slab", "count": 2},
                "neoforge:conditions": [{"type": "gem:flag", "flag": flag}]})
            .to_string()
        };
        let other_mod =
            json!({"type": "minecraft:stonecutting", "ingredient": {"item": "minecraft:stone"},
            "result": {"id": "minecraft:stone_slab", "count": 2},
            "neoforge:conditions": [{"type": "neoforge:mod_loaded", "modid": "absent"}]})
            .to_string();
        for (name, text) in [
            (
                "META-INF/neoforge.mods.toml",
                "license = \"MIT\"\n[[mods]]\nmodId = \"gem\"\nversion = \"1.0\"\n".to_owned(),
            ),
            ("data/gem/recipe/on.json", recipe("on")),
            ("data/gem/recipe/off.json", recipe("off")),
            ("data/gem/recipe/other.json", other_mod),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let info = crate::jar::read(&jar).unwrap();
        let pack = Pack {
            loaded: &|m| m == "gem",
            mods: &|_| false,
        };
        let facts: Facts = serde_json::from_value(json!({"blocks": {}, "items": {},
            "recipes": {"gem:on": {"type": "minecraft:stonecutting"}}}))
        .unwrap();
        let out = dir.join("with-facts");
        let report = carry(
            &jar,
            &info,
            &out,
            Some(&facts),
            &|_| true,
            &pack,
            &BTreeMap::new(),
        )
        .unwrap();
        let on: Value =
            serde_json::from_slice(&fs::read(out.join("carry/data/gem/recipe/on.json")).unwrap())
                .unwrap();
        assert_eq!(on["ingredient"], json!("minecraft:stone"));
        assert!(on.get("neoforge:conditions").is_none());
        assert_eq!(
            report.recipes_off,
            ["data/gem/recipe/off.json", "data/gem/recipe/other.json"]
        );
        assert!(!out.join("carry/data/gem/recipe/off.json").exists());
        // Without the oracle: NeoForge's own conditions are read, a mod's own can't be.
        let out = dir.join("no-facts");
        let report = carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
        assert_eq!(
            report.recipes_off,
            [
                "data/gem/recipe/on.json",
                "data/gem/recipe/off.json",
                "data/gem/recipe/other.json"
            ]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A machine's recipe behind a mod's own condition: what the oracle saw pass is dropped, NeoForge's own stays.
    #[test]
    fn conditions_only_a_mod_can_answer_are_dropped_from_kept_recipes() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-port-pack-own-conditions-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("gem-1.0.jar");
        let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
        let own = json!({"type": "gem:flag", "flag": "on"});
        let not_own = json!({"type": "neoforge:not", "value": {"type": "gem:flag", "flag": "off"}});
        let any = json!({"type": "neoforge:or", "values": [own, {"type": "neoforge:false"}]});
        let loaded = json!({"type": "neoforge:mod_loaded", "modid": "press"});
        let present = json!({"type": "neoforge:not", "value": {"type": "neoforge:mod_loaded", "modid": "absent"}});
        let recipe = |conditions: Value| {
            json!({"type": "press:pressing", "ingredients": [{"item": "minecraft:stone"}],
                "results": [{"id": "minecraft:gravel"}], "neoforge:conditions": conditions})
            .to_string()
        };
        for (name, text) in [
            (
                "META-INF/neoforge.mods.toml",
                "license = \"MIT\"\n[[mods]]\nmodId = \"gem\"\nversion = \"1.0\"\n".to_owned(),
            ),
            ("data/gem/recipe/own.json", recipe(json!([own]))),
            (
                "data/gem/recipe/mixed.json",
                recipe(json!([own, loaded, not_own, any, present])),
            ),
            ("data/gem/recipe/plain.json", recipe(json!([loaded]))),
            ("data/gem/recipe/off.json", recipe(json!([own]))),
            (
                "data/gem/recipe/old.json",
                json!({"type": "minecraft:stonecutting", "ingredient": {"item": "minecraft:stone"},
                    "result": {"item": "minecraft:gravel"}, "neoforge:conditions": [own]})
                .to_string(),
            ),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let info = crate::jar::read(&jar).unwrap();
        let pack = Pack {
            loaded: &|m| m == "gem" || m == "press",
            mods: &|_| false,
        };
        let ran = json!({"type": "press:pressing"});
        let facts: Facts = serde_json::from_value(json!({"blocks": {}, "items": {},
            "recipes": {"gem:own": ran, "gem:mixed": ran, "gem:plain": ran, "gem:old": {"type": "minecraft:stonecutting"}}}))
        .unwrap();
        let out = dir.join("out");
        let report = carry(
            &jar,
            &info,
            &out,
            Some(&facts),
            &|_| true,
            &pack,
            &BTreeMap::new(),
        )
        .unwrap();
        let read = |name: &str| -> Value {
            let file = out.join(format!("carry/data/gem/recipe/{name}.json"));
            serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
        };
        assert!(read("own").get("neoforge:conditions").is_none());
        assert_eq!(read("own")["results"], json!([{"id": "minecraft:gravel"}]));
        assert_eq!(
            read("mixed")["neoforge:conditions"],
            json!([loaded, present])
        );
        assert_eq!(read("plain")["neoforge:conditions"], json!([loaded]));
        // One of vanilla's types that is otherwise carried as it was.
        assert!(read("old").get("neoforge:conditions").is_none());
        assert_eq!(read("old")["result"], json!({"item": "minecraft:gravel"}));
        assert_eq!(report.recipes_off, ["data/gem/recipe/off.json"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Seeds place a block of another name (`BlockItem.getBlock`): the item is carried binding that block,
    /// and an item whose block is left out stays out.
    #[test]
    fn items_place_their_block_of_another_name() {
        let dir =
            std::env::temp_dir().join(format!("horizon-port-pack-seeds-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("gem-1.0.jar");
        let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
        zip.start_file(
            "META-INF/neoforge.mods.toml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"license = \"MIT\"\n[[mods]]\nmodId = \"gem\"\nversion = \"1.0\"\n")
            .unwrap();
        zip.finish().unwrap();
        let info = crate::jar::read(&jar).unwrap();
        let block = |class: &str, item: &str| {
            json!({"class": [class, "net.minecraft.world.level.block.Block"], "properties": {}, "default": "",
                "item": item, "explosion_resistance": 3.0, "friction": 0.6, "speed_factor": 1.0,
                "jump_factor": 1.0, "states": {"": {"hardness": 2.0, "emission": 0, "requires_tool": false,
                    "map_color_id": 13, "sound": {"break": "wood"}, "outline": [[0, 0, 0, 1, 1, 1]],
                    "collision": [[0, 0, 0, 1, 1, 1]]}}})
        };
        let seeds = |b: &str| {
            json!({"class": "net.minecraft.world.item.ItemNameBlockItem", "max_stack_size": 64,
                "rarity": "common", "block": b})
        };
        let facts: Facts = serde_json::from_value(json!({
            "blocks": {
                "minecraft:oak_planks": block("net.minecraft.world.level.block.Block", "minecraft:oak_planks"),
                "gem:cabbages": block("gem.Cabbages", "gem:cabbage_seeds"),
            },
            "items": {"gem:cabbage_seeds": seeds("gem:cabbages"), "gem:lost_seeds": seeds("gem:lost")}
        }))
        .unwrap();
        let pack = Pack {
            loaded: &|_| true,
            mods: &|_| false,
        };
        let out = dir.join("out");
        let report = carry(
            &jar,
            &info,
            &out,
            Some(&facts),
            &|_| true,
            &pack,
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(
            report.items_unknown.keys().collect::<Vec<_>>(),
            ["lost_seeds"]
        );
        let carried = out.join("carry");
        let package = horizon_mod_package::Package::read(&carried).unwrap();
        let content = horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
        let item = content
            .items
            .iter()
            .find(|i| i.id == "gem:cabbage_seeds")
            .unwrap();
        assert_eq!(item.block.as_deref(), Some("gem:cabbages"));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A block lower than its template is carried with its own boxes, and one that can be walked through
    /// with none to collide with.
    #[test]
    fn blocks_are_carried_with_their_own_shapes() {
        let dir =
            std::env::temp_dir().join(format!("horizon-port-pack-shapes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("gem-1.0.jar");
        let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
        zip.start_file(
            "META-INF/neoforge.mods.toml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"license = \"MIT\"\n[[mods]]\nmodId = \"gem\"\nversion = \"1.0\"\n")
            .unwrap();
        zip.finish().unwrap();
        let info = crate::jar::read(&jar).unwrap();
        let block = |class: &str, item: &str, outline: &Value, collision: &Value| {
            json!({"class": [class, "net.minecraft.world.level.block.Block"], "properties": {}, "default": "",
                "item": item, "explosion_resistance": 3.0, "friction": 0.6, "speed_factor": 1.0,
                "jump_factor": 1.0, "states": {"": {"hardness": 2.0, "emission": 0, "requires_tool": false,
                    "map_color_id": 13, "sound": {"break": "wood"}, "outline": outline,
                    "collision": collision}}})
        };
        let item = |b: &str| {
            json!({"class": "net.minecraft.world.item.BlockItem", "max_stack_size": 64,
                "rarity": "common", "block": b})
        };
        let (cube, low) = (json!([[0, 0, 0, 1, 1, 1]]), json!([[0, 0, 0, 1, 0.5, 1]]));
        let facts: Facts = serde_json::from_value(json!({
            "blocks": {
                "minecraft:oak_planks":
                    block("net.minecraft.world.level.block.Block", "minecraft:oak_planks", &cube, &cube),
                "gem:bench": block("gem.Bench", "gem:bench", &low, &low),
                "gem:curtain": block("gem.Curtain", "gem:curtain", &low, &json!([])),
                "gem:crate": block("gem.Crate", "gem:crate", &cube, &cube),
            },
            "items": {"gem:bench": item("gem:bench"), "gem:curtain": item("gem:curtain"),
                "gem:crate": item("gem:crate")}
        }))
        .unwrap();
        let pack = Pack {
            loaded: &|_| true,
            mods: &|_| false,
        };
        let out = dir.join("out");
        carry(
            &jar,
            &info,
            &out,
            Some(&facts),
            &|_| true,
            &pack,
            &BTreeMap::new(),
        )
        .unwrap();
        // What was written loads as a content mod.
        let carried = out.join("carry");
        let package = horizon_mod_package::Package::read(&carried).unwrap();
        horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
        let shapes = |name: &str| {
            let file = carried.join(format!("data/gem/horizon/block/{name}.json"));
            let v: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
            (v.get("shapes").cloned(), v.get("collision_shapes").cloned())
        };
        let only = |boxes: Value| Some(json!({ "default": boxes }));
        assert_eq!(shapes("bench"), (only(low.clone()), None));
        assert_eq!(shapes("curtain"), (only(low), only(json!([]))));
        assert_eq!(shapes("crate"), (None, None));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A jar entry whose name escapes through a Windows separator writes
    /// nothing: not into `carry`, not into `outside`, nowhere.
    #[test]
    fn entry_names_cannot_escape_the_output() {
        let dir =
            std::env::temp_dir().join(format!("horizon-port-pack-esc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("evil-1.0.jar");
        let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
        for (name, text) in [
            (
                "META-INF/neoforge.mods.toml",
                "license = \"MIT\"\n[[mods]]\nmodId = \"evil\"\nversion = \"1.0\"\n",
            ),
            ("data/evil/recipe/..\\..\\..\\evil.json", "{}"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let info = crate::jar::read(&jar).unwrap();
        let out = dir.join("work/mods/evil");
        let pack = Pack {
            loaded: &|_| true,
            mods: &|_| false,
        };
        let report = carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
        assert_eq!(report.copied, 0);
        assert!(report.outside.is_empty());
        assert!(!dir.join("evil.json").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A 1.21.1 model drawing vanilla's chain is carried with 26.3's
    /// `iron_chain` model and texture; other ids that start alike stay.
    #[test]
    fn carried_models_name_the_renamed_chain() {
        let dir =
            std::env::temp_dir().join(format!("horizon-port-pack-chain-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("pulley-1.0.jar");
        let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
        for (name, text) in [
            (
                "META-INF/neoforge.mods.toml",
                "license = \"MIT\"\n[[mods]]\nmodId = \"pulley\"\nversion = \"1.0\"\n",
            ),
            (
                "assets/pulley/models/block/pulley.json",
                r#"{"parent": "block/chain", "textures": {"0": "minecraft:block/chain",
                    "1": "item/chain", "2": "pulley:block/chain",
                    "3": "minecraft:block/chain_command_block_back"}}"#,
            ),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let info = crate::jar::read(&jar).unwrap();
        let out = dir.join("work/mods/pulley");
        let pack = Pack {
            loaded: &|_| true,
            mods: &|_| false,
        };
        carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
        let model: Value = serde_json::from_slice(
            &fs::read(out.join("carry/assets/pulley/models/block/pulley.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            model,
            json!({"parent": "minecraft:block/iron_chain", "textures": {
                "0": "minecraft:block/iron_chain", "1": "minecraft:item/iron_chain",
                "2": "pulley:block/chain", "3": "minecraft:block/chain_command_block_back"}})
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Tom's Simple Storage writes `"uvlock": "true"`: 1.21.1 read a block state variant with Gson, which
    /// took strings for booleans and numbers; 26.3's codec does not, and the whole block state failed.
    #[test]
    fn block_state_variants_take_strings_as_their_booleans_and_numbers() {
        let mut state = json!({"multipart": [{"apply": {"uvlock": "true", "x": "90",
            "model": "t:block/cable"}, "when": {"x": "1", "down": "false"}}],
            "variants": {"": [{"model": "t:a", "y": 180, "weight": "3"}]}});
        assert!(renamed_assets(&mut state));
        assert_eq!(
            state,
            json!({"multipart": [{"apply": {"uvlock": true, "x": 90, "model": "t:block/cable"},
                "when": {"x": "1", "down": "false"}}],
                "variants": {"": [{"model": "t:a", "y": 180, "weight": 3}]}})
        );
    }

    /// 1.21.1's farmland template (`dirt` and `top`) is 26.3's `template_cube_bottom_top_indented`, whose
    /// dirt is its `side` and `bottom` (26.3's farmland model).
    #[test]
    fn farmland_template_is_26_3s_indented_cube() {
        let mut model = json!({"parent": "block/template_farmland",
            "textures": {"dirt": "minecraft:block/gravel", "top": "m:block/raked"}});
        assert!(renamed_assets(&mut model));
        assert_eq!(
            model,
            json!({"parent": "minecraft:block/template_cube_bottom_top_indented", "textures": {
                "dirt": "minecraft:block/gravel", "side": "minecraft:block/gravel",
                "bottom": "minecraft:block/gravel", "top": "m:block/raked"}})
        );
    }
}
