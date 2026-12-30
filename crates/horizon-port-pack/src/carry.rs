//! Step 4, carry-over: a jar's `assets/` and `data/` into a folder content
//! mod (API 0.2) for local use. Files are copied, never code; recipes are
//! upgraded from 1.21.1 to 26.3, item models get their `items/` client
//! definitions, and each blockstate gets a vanilla template guessed from its
//! properties until the oracle's facts replace the guess.
use crate::{jar::JarInfo, oracle::Facts};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

mod registration;
mod upgrade;

pub(crate) use registration::makes_liquid;
use registration::{
    drop_unanswered_conditions, manifest_version, own_recipe_path, recipe_never_read, recipe_off,
    stone_template, tagged_armor, tagged_pickaxe, tags_used, unregistered_files,
};
use upgrade::java_damage_values;
pub use upgrade::{
    block_template, ingredient, properties, renamed_assets, renamed_id, renamed_ids, template,
    upgrade_advancement, upgrade_loot, upgrade_predicate, upgrade_recipe,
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

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests;
