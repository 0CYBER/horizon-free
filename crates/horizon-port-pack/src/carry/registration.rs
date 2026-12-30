use super::{Report, lenient_json, split, upgrade::parts};
use crate::oracle::Facts;
use horizon_mod_package::dependencies::parse_version;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// Drops the conditions of a kept recipe that only a mod's own code can answer (a config flag's):
/// all of a kept recipe's passed (`recipe_off`), and Horizon refuses to start over a recipe with
/// one it doesn't know. NeoForge's own stay. True when the recipe changed.
pub(super) fn drop_unanswered_conditions(recipe: &mut Value) -> bool {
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
pub(super) fn recipe_off(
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
pub(super) fn recipe_never_read(name: &str, facts: Option<&Facts>) -> bool {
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
pub(super) fn own_recipe_path(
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
pub(super) fn manifest_version(version: &str) -> String {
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
pub(super) fn recipe_ingredients(recipe: &Value) -> Vec<&str> {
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
pub(super) fn unregistered_files(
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
pub(super) fn tagged_armor(inside: &Path) -> BTreeMap<String, &'static str> {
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

/// The stone block of a shape [`template`](super::template) guesses as oak: a slab, stairs, button or
/// pressure plate a pickaxe mines. Other templates have no stone twin and stay as they are.
pub(super) fn stone_template(template: &'static str) -> &'static str {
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
pub(super) fn tagged_pickaxe(inside: &Path) -> BTreeSet<String> {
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
pub(super) fn tags_used(v: &Value, out: &mut BTreeSet<String>) {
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
