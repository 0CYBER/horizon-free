//! Recipe upgrades applied when building an `.hmod`. The game parser stays
//! pinned to the current vanilla ingredient codec; only packaged mod recipes
//! get the 1.21.1 `item` and `tag` ingredient forms rewritten.

use serde_json::Value;
use std::collections::BTreeMap;

const INGREDIENT_KEYS: [&str; 23] = [
    "ingredient",
    "ingredients",
    "base",
    "addition",
    "template",
    "input",
    "reagent",
    "banner",
    "target",
    "material",
    "dye",
    "source",
    "shell",
    "fuel",
    "star",
    "trail",
    "twinkle",
    "map",
    "back",
    "left",
    "right",
    "front",
    "item",
];
const INGREDIENT_MAPS: [&str; 2] = ["key", "shapes"];

/// Upgrade old item and tag holder objects in the vanilla recipe slots of a
/// mod before its files are placed in the `.hmod`. Keep these keys aligned
/// with the recipe ingredient slots in `horizon-client/src/crafting.rs`.
pub(super) fn normalize_legacy_ingredients(
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    for (path, bytes) in files {
        if !recipe_file(path) {
            continue;
        }
        let Ok(mut recipe) = serde_json::from_slice::<Value>(bytes) else {
            continue;
        };
        if !recipe["type"]
            .as_str()
            .is_some_and(|kind| kind.starts_with("minecraft:"))
        {
            continue;
        }

        let mut changed = false;
        // A brewing slot is an object that keeps its ingredient in `item`.
        let brewing = recipe["type"] == "minecraft:brewing";
        for key in INGREDIENT_KEYS {
            let slot = recipe.get_mut(key);
            let slot = if brewing {
                slot.and_then(|slot| slot.get_mut("item"))
            } else {
                slot
            };
            if let Some(slot) = slot {
                changed |= normalize_slot(slot);
            }
        }
        for key in INGREDIENT_MAPS {
            for slot in recipe
                .get_mut(key)
                .and_then(Value::as_object_mut)
                .into_iter()
                .flat_map(|map| map.values_mut())
            {
                changed |= normalize_slot(slot);
            }
        }
        if changed {
            *bytes = serde_json::to_vec(&recipe).map_err(|error| format!("{path}: {error}"))?;
        }
    }
    Ok(())
}

fn recipe_file(path: &str) -> bool {
    let Some((namespace, resource)) = path
        .strip_prefix("data/")
        .and_then(|path| path.split_once('/'))
    else {
        return false;
    };
    !namespace.is_empty()
        && resource
            .strip_prefix("recipe/")
            .is_some_and(|file| file.ends_with(".json"))
}

fn legacy_id(value: &Value) -> Option<String> {
    let object = value.as_object()?;
    if object.len() != 1 {
        return None;
    }
    object
        .get("item")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            object
                .get("tag")
                .and_then(Value::as_str)
                .map(|tag| format!("#{tag}"))
        })
}

fn normalize_slot(value: &mut Value) -> bool {
    if let Some(id) = legacy_id(value) {
        *value = Value::String(id);
        return true;
    }
    match value {
        Value::Array(entries) => {
            let mut changed = false;
            for entry in entries {
                changed |= normalize_slot(entry);
            }
            changed
        }
        Value::Object(fields) => {
            let mut changed = false;
            for field in fields.values_mut() {
                changed |= normalize_slot(field);
            }
            changed
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn upgrades_only_legacy_ingredients_in_vanilla_recipe_slots() {
        let mut files = BTreeMap::from([(
            "data/ruby/recipe/glass_bottle.json".to_owned(),
            br##"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"minecraft:glass_bottle"},{"tag":"c:ingots/iron"}],"result":{"item":"minecraft:diamond"}}"##.to_vec(),
        )]);

        normalize_legacy_ingredients(&mut files).unwrap();

        let recipe: Value =
            serde_json::from_slice(&files["data/ruby/recipe/glass_bottle.json"]).unwrap();
        assert_eq!(
            recipe,
            json!({
                "type": "minecraft:crafting_shapeless",
                "ingredients": ["minecraft:glass_bottle", "#c:ingots/iron"],
                "result": {"item": "minecraft:diamond"}
            })
        );
    }

    #[test]
    fn upgrades_legacy_ingredients_in_shaped_recipe_keys() {
        let mut files = BTreeMap::from([(
            "data/ruby/recipe/stone.json".to_owned(),
            br#"{"type":"minecraft:crafting_shaped","pattern":["A"],"key":{"A":{"item":"minecraft:stone"}},"result":{"id":"minecraft:stone"}}"#.to_vec(),
        )]);

        normalize_legacy_ingredients(&mut files).unwrap();

        let recipe: Value = serde_json::from_slice(&files["data/ruby/recipe/stone.json"]).unwrap();
        assert_eq!(recipe["key"]["A"], "minecraft:stone");
    }

    #[test]
    fn a_brewing_slot_keeps_its_object_around_the_ingredient() {
        let mut files = BTreeMap::from([
            (
                "data/ruby/recipe/fizz.json".to_owned(),
                br#"{"type":"minecraft:brewing","input":{"item":"minecraft:glass_bottle"},"reagent":{"item":{"tag":"c:gunpowders"}},"output":{"id":"minecraft:diamond"}}"#.to_vec(),
            ),
            (
                "data/ruby/recipe/dyed.json".to_owned(),
                br#"{"type":"minecraft:crafting_transmute","input":{"item":"minecraft:bundle"},"material":{"item":"minecraft:red_dye"},"result":{"id":"minecraft:red_bundle"}}"#.to_vec(),
            ),
        ]);

        normalize_legacy_ingredients(&mut files).unwrap();

        let recipe = |name: &str| -> Value { serde_json::from_slice(&files[name]).unwrap() };
        let brewing = recipe("data/ruby/recipe/fizz.json");
        assert_eq!(brewing["input"], json!({"item": "minecraft:glass_bottle"}));
        assert_eq!(brewing["reagent"], json!({"item": "#c:gunpowders"}));
        assert_eq!(
            recipe("data/ruby/recipe/dyed.json")["input"],
            "minecraft:bundle"
        );
    }

    #[test]
    fn upgrades_nested_legacy_ingredients_in_neoforge_combinators() {
        let mut files = BTreeMap::from([(
            "data/ruby/recipe/compound.json".to_owned(),
            br#"{"type":"minecraft:crafting_shapeless","ingredients":[{"type":"neoforge:compound","children":[{"type":"neoforge:intersection","children":[{"item":"minecraft:iron_ingot"},{"tag":"c:ingots/iron"}]},{"type":"neoforge:difference","base":{"item":"minecraft:stick"},"subtracted":{"tag":"c:rods/wooden"}}]}],"result":{"id":"minecraft:diamond"}}"#.to_vec(),
        )]);

        normalize_legacy_ingredients(&mut files).unwrap();

        let recipe: Value =
            serde_json::from_slice(&files["data/ruby/recipe/compound.json"]).unwrap();
        assert_eq!(
            recipe["ingredients"][0],
            json!({
                "type": "neoforge:compound",
                "children": [
                    {
                        "type": "neoforge:intersection",
                        "children": ["minecraft:iron_ingot", "#c:ingots/iron"]
                    },
                    {
                        "type": "neoforge:difference",
                        "base": "minecraft:stick",
                        "subtracted": "#c:rods/wooden"
                    }
                ]
            })
        );
    }

    #[test]
    fn leaves_non_recipe_and_non_vanilla_recipe_files_unchanged() {
        let old = br#"{"type":"example:custom","ingredient":{"item":"minecraft:stone"}}"#;
        let mut files = BTreeMap::from([
            ("data/ruby/recipe/custom.json".to_owned(), old.to_vec()),
            (
                "data/ruby/loot_table/chest.json".to_owned(),
                br#"{"item":"minecraft:stone"}"#.to_vec(),
            ),
        ]);
        let before = files.clone();

        normalize_legacy_ingredients(&mut files).unwrap();

        assert_eq!(files, before);
    }
}
