//! Machines from a carried mod's own processing recipes: a Java mod's crusher,
//! alloy smelter or generator registers a recipe type and reads its recipes from
//! JSON. The port pack writes them as Horizon machine declarations
//! (`data/<id>/horizon/machine/`), which a block entity no native mod claims
//! ticks from (`docs/modpacks.md`).

use horizon_mod_package::content::{Machine, MachineOutput, MachineRecipe, namespaced_id};
use serde_json::Value;
use std::collections::BTreeMap;

/// The keys a processing recipe names its inputs with, in the order tried.
const INPUTS: [&str; 5] = ["ingredients", "inputs", "input", "ingredient", "items"];
/// The keys it names its outputs with.
const OUTPUTS: [&str; 4] = ["result", "output", "results", "outputs"];
/// The keys it names its work time with, in ticks.
const TIMES: [&str; 5] = [
    "processing_time",
    "cooking_time",
    "duration",
    "time",
    "ticks",
];
/// The keys it names its energy cost with, in FE.
const ENERGIES: [&str; 5] = ["energy", "energy_cost", "energy_required", "power", "fe"];

/// Whether a recipe type's path is a plain folder path under `machine/`: components
/// that are not empty, `.`, `..`, or a separator of another system.
pub fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..") && !part.contains('\\') && !part.contains(':')
        })
}

/// One machine recipe from a recipe file, if it is a plain processing recipe:
/// inputs 26.3 can match, outputs, and a positive time. `kind` is its recipe type.
pub fn recipe(kind: &str, v: &Value) -> Option<MachineRecipe> {
    if kind.starts_with("minecraft:") {
        return None;
    }
    let (key, value) = INPUTS.iter().find_map(|k| Some((*k, v.get(*k)?)))?;
    let inputs = inputs(key, value)?;
    if !inputs.iter().all(input) {
        return None;
    }
    let outputs = outputs(OUTPUTS.iter().find_map(|k| v.get(*k))?);
    if inputs.is_empty() || outputs.is_empty() {
        return None;
    }
    let time = whole_number(&TIMES, v)??;
    if time == 0 {
        return None;
    }
    let energy = match whole_number(&ENERGIES, v) {
        None => 0,
        Some(Some(e)) => e,
        Some(None) => return None,
    };
    Some(MachineRecipe {
        inputs,
        outputs,
        time,
        energy,
    })
}

/// Every machine of a carried mod's recipe files, by recipe type id, in the
/// order of `files`, along with the file keys that converted into each machine.
pub(crate) fn machines_with_files<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a Value)>,
    id: &str,
) -> BTreeMap<String, (Machine, Vec<&'a str>)> {
    let mut out: BTreeMap<String, (Machine, Vec<&'a str>)> = BTreeMap::new();
    for (file, v) in files {
        let Some(kind) = v["type"].as_str() else {
            continue;
        };
        if kind.split_once(':').map(|(ns, _)| ns) != Some(id) {
            continue;
        }
        let Some(recipe) = recipe(kind, v) else {
            continue;
        };
        let (machine, sources) = out.entry(kind.to_owned()).or_insert_with(|| {
            (
                Machine {
                    id: kind.to_owned(),
                    recipes: Vec::new(),
                },
                Vec::new(),
            )
        });
        machine.recipes.push(recipe);
        sources.push(file);
    }
    out
}

/// Every machine of a carried mod's recipe files, by recipe type id, in the
/// order of `files`. Only `id`'s own recipe types become machines: a recipe for
/// another mod's machine is that mod's carry's.
pub fn machines<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a Value)>,
    id: &str,
) -> BTreeMap<String, Machine> {
    machines_with_files(files, id)
        .into_iter()
        .map(|(k, (m, _))| (k, m))
        .collect()
}

/// The keys that name one ingredient, which may itself list alternatives.
const SINGULAR_INPUTS: [&str; 2] = ["input", "ingredient"];

/// One field's inputs: each entry of a list is a slot (1.21.1's `ingredients`),
/// converted to 26.3's form ([crate::carry::ingredient]); a single value is one
/// slot, and a list under a singular key is one slot of alternatives. None
/// when a slot has no 26.3 form (a custom ingredient type).
fn inputs(key: &str, v: &Value) -> Option<Vec<Value>> {
    let slots: Vec<&Value> = match v {
        Value::Array(list) if !SINGULAR_INPUTS.contains(&key) => list.iter().collect(),
        one => vec![one],
    };
    slots.into_iter().map(crate::carry::ingredient).collect()
}

/// Whether an input is a form the game can match: an item id, a `#tag` or a
/// list of item ids.
fn input(v: &Value) -> bool {
    match v {
        Value::String(s) => namespaced_id(s.strip_prefix('#').unwrap_or(s)),
        Value::Array(list) => {
            !list.is_empty()
                && list.iter().all(|v| {
                    v.as_str()
                        .is_some_and(|s| !s.starts_with('#') && namespaced_id(s))
                })
        }
        _ => false,
    }
}

/// One field's outputs: each entry of a list is an output, a single value one.
/// All or nothing: one output with no 26.3 form leaves none, so the recipe is
/// not carried with the rest of its outputs silently missing.
fn outputs(v: &Value) -> Vec<MachineOutput> {
    let entries: Vec<&Value> = match v {
        Value::Array(list) => list.iter().collect(),
        one => vec![one],
    };
    entries
        .into_iter()
        .map(output)
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

/// One output: a bare item id, or an object with `id` (26.3) or `item` (1.21.1),
/// a `count` and maybe a `chance`. A liquid has no form here.
fn output(v: &Value) -> Option<MachineOutput> {
    match v {
        Value::String(id) if namespaced_id(id) => Some(MachineOutput {
            id: id.clone(),
            count: 1,
            chance: None,
        }),
        Value::Object(o) if !crate::carry::makes_liquid(v) => {
            let id = o.get("id").or_else(|| o.get("item"))?.as_str()?;
            if !namespaced_id(id) {
                return None;
            }
            // A default only when the field is absent: a value the declaration
            // can't hold refuses the output instead of becoming another one.
            let count = match o.get("count") {
                None => 1,
                Some(c) => u32::try_from(c.as_u64()?)
                    .ok()
                    .filter(|c| (1..=99).contains(c))?,
            };
            let chance = match o.get("chance") {
                None => None,
                Some(c) => {
                    let c = c.as_f64()? as f32;
                    if !c.is_finite() || !(0.0..=1.0).contains(&c) {
                        return None;
                    }
                    Some(c)
                }
            };
            Some(MachineOutput {
                id: id.to_owned(),
                count,
                chance,
            })
        }
        _ => None,
    }
}

/// The first of `keys` present in `v`, as an exact `u32` integer:
/// `None` when none of `keys` is present, `Some(None)` when the present value
/// is negative, fractional, non-numeric, or larger than `u32::MAX`.
fn whole_number(keys: &[&str], v: &Value) -> Option<Option<u32>> {
    keys.iter()
        .find_map(|k| v.get(*k))
        .map(|val| val.as_u64().and_then(|n| u32::try_from(n).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_inputs_outputs_time_and_energy() {
        let v = json!({
            "type": "gem:crushing",
            "ingredients": [{"item": "minecraft:iron_ore"}, {"tag": "c:raw_materials"}],
            "result": {"id": "gem:dust", "count": 2},
            "processing_time": 100,
            "energy": 40
        });
        assert_eq!(
            recipe("gem:crushing", &v),
            Some(MachineRecipe {
                inputs: vec![json!("minecraft:iron_ore"), json!("#c:raw_materials")],
                outputs: vec![MachineOutput {
                    id: "gem:dust".into(),
                    count: 2,
                    chance: None,
                }],
                time: 100,
                energy: 40,
            })
        );
    }

    #[test]
    fn chance_outputs_and_output_lists() {
        let v = json!({
            "type": "gem:sifting",
            "input": "minecraft:gravel",
            "outputs": [
                {"item": "minecraft:flint", "chance": 0.25},
                "minecraft:sand"
            ],
            "time": 20
        });
        assert_eq!(
            recipe("gem:sifting", &v).unwrap().outputs,
            [
                MachineOutput {
                    id: "minecraft:flint".into(),
                    count: 1,
                    chance: Some(0.25),
                },
                MachineOutput {
                    id: "minecraft:sand".into(),
                    count: 1,
                    chance: None,
                },
            ]
        );
    }

    #[test]
    fn vanilla_types_and_recipes_without_a_time_are_not_machines() {
        let smelting = json!({
            "type": "minecraft:smelting",
            "ingredient": "minecraft:iron_ore",
            "result": "minecraft:iron_ingot",
            "cooking_time": 200
        });
        assert_eq!(recipe("minecraft:smelting", &smelting), None);
        let crafting = json!({
            "type": "gem:crafting",
            "ingredients": ["gem:gem"],
            "result": "gem:block"
        });
        assert_eq!(recipe("gem:crafting", &crafting), None);
    }

    #[test]
    fn a_singular_ingredient_list_is_one_slot_of_alternatives() {
        let v = json!({
            "type": "gem:smelting",
            "ingredient": ["minecraft:coal", "minecraft:charcoal"],
            "result": "minecraft:torch",
            "time": 20
        });
        assert_eq!(
            recipe("gem:smelting", &v).unwrap().inputs,
            [json!(["minecraft:coal", "minecraft:charcoal"])]
        );
        // A list-valued key still means one slot per entry.
        let v = json!({
            "type": "gem:crushing",
            "ingredients": ["minecraft:iron_ore", "minecraft:gold_ore"],
            "result": "gem:dust",
            "time": 20
        });
        assert_eq!(
            recipe("gem:crushing", &v).unwrap().inputs,
            [json!("minecraft:iron_ore"), json!("minecraft:gold_ore")]
        );
    }

    #[test]
    fn an_unsupported_output_leaves_the_recipe_alone() {
        // The fluid has no 26.3 machine output form: the sand alone would lie.
        let v = json!({
            "type": "gem:press",
            "input": "minecraft:gravel",
            "outputs": ["minecraft:sand", {"fluid": "example:oil", "amount": 1000}],
            "time": 20
        });
        assert_eq!(recipe("gem:press", &v), None);
    }

    #[test]
    fn an_out_of_range_count_or_chance_leaves_the_recipe_alone() {
        for bad in [
            json!({"item": "minecraft:sand", "count": 100}),
            json!({"item": "minecraft:sand", "count": 0}),
            json!({"item": "minecraft:sand", "chance": -0.1}),
            json!({"item": "minecraft:sand", "chance": 1.5}),
        ] {
            let v = json!({
                "type": "gem:press",
                "input": "minecraft:gravel",
                "outputs": [bad],
                "time": 20
            });
            assert_eq!(recipe("gem:press", &v), None, "{bad}");
        }
        let v = json!({
            "type": "gem:press",
            "input": "minecraft:gravel",
            "outputs": [{"item": "minecraft:sand", "count": 99, "chance": 1.0}],
            "time": 20
        });
        let out = recipe("gem:press", &v).unwrap().outputs;
        assert_eq!((out[0].count, out[0].chance), (99, Some(1.0)));
    }

    #[test]
    fn an_out_of_range_or_fractional_time_or_energy_leaves_the_recipe_alone() {
        for bad in [
            json!({"type": "gem:press", "input": "minecraft:gravel", "result": "minecraft:sand", "time": 0}),
            json!({"type": "gem:press", "input": "minecraft:gravel", "result": "minecraft:sand", "time": -10}),
            json!({"type": "gem:press", "input": "minecraft:gravel", "result": "minecraft:sand", "time": 20.6}),
            json!({"type": "gem:press", "input": "minecraft:gravel", "result": "minecraft:sand", "time": 5_000_000_000u64}),
            json!({"type": "gem:press", "input": "minecraft:gravel", "result": "minecraft:sand", "time": 20, "energy": -100}),
            json!({"type": "gem:press", "input": "minecraft:gravel", "result": "minecraft:sand", "time": 20, "energy": 12.5}),
            json!({"type": "gem:press", "input": "minecraft:gravel", "result": "minecraft:sand", "time": 20, "energy": 5_000_000_000u64}),
        ] {
            assert_eq!(recipe("gem:press", &bad), None, "{bad}");
        }
        let ok = json!({
            "type": "gem:press",
            "input": "minecraft:gravel",
            "result": "minecraft:sand",
            "time": 20,
            "energy": 0
        });
        assert_eq!(recipe("gem:press", &ok).unwrap().energy, 0);
    }

    #[test]
    fn a_type_path_stays_under_the_machine_folder() {
        assert!(safe_path("processing/crushing"));
        assert!(safe_path("alloy-smelter"));
        assert!(!safe_path(""));
        assert!(!safe_path("../escaped"));
        assert!(!safe_path("a/../../b"));
        assert!(!safe_path("/abs"));
        assert!(!safe_path("a//b"));
        assert!(!safe_path("a/./b"));
        assert!(!safe_path("a\\b"));
        assert!(!safe_path("a:b"));
    }

    #[test]
    fn a_custom_ingredient_leaves_the_recipe_alone() {
        let v = json!({
            "type": "gem:infuse",
            "ingredients": [{"type": "gem:ore", "tag": "c:ores"}],
            "result": "gem:gem",
            "time": 60
        });
        assert_eq!(recipe("gem:infuse", &v), None);
    }

    #[test]
    fn machines_group_by_the_mods_own_recipe_types() {
        let a = json!({
            "type": "gem:crushing",
            "ingredients": ["minecraft:iron_ore"],
            "result": "gem:iron_dust",
            "time": 100
        });
        let b = json!({
            "type": "gem:crushing",
            "ingredients": ["minecraft:gold_ore"],
            "result": "gem:gold_dust",
            "time": 100
        });
        let other = json!({
            "type": "other:crushing",
            "ingredients": ["minecraft:copper_ore"],
            "result": "other:copper_dust",
            "time": 100
        });
        let found = machines(
            [
                ("data/gem/recipe/iron.json", &a),
                ("data/gem/recipe/gold.json", &b),
                ("data/gem/recipe/copper.json", &other),
            ],
            "gem",
        );
        assert_eq!(found.len(), 1);
        let machine = &found["gem:crushing"];
        assert_eq!(machine.id, "gem:crushing");
        assert_eq!(machine.recipes.len(), 2);
        assert_eq!(machine.recipes[0].outputs[0].id, "gem:iron_dust");
        assert_eq!(machine.recipes[1].outputs[0].id, "gem:gold_dust");
    }
}
