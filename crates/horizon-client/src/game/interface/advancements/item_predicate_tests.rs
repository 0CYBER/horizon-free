use super::*;
use serde_json::json;

struct Nowhere;
impl adv::World for Nowhere {
    fn dimension(&self) -> &str {
        "minecraft:overworld"
    }
    fn weather(&self) -> (bool, bool) {
        (false, false)
    }
    fn biome(&self, _: [i32; 3]) -> String {
        String::new()
    }
    fn structures(&self, _: [i32; 3]) -> Vec<String> {
        Vec::new()
    }
    fn block(&self, _: [i32; 3]) -> (String, BTreeMap<String, String>) {
        ("minecraft:air".into(), BTreeMap::new())
    }
    fn fluid(&self, _: [i32; 3]) -> Option<String> {
        None
    }
    fn can_see_sky(&self, _: [i32; 3]) -> bool {
        true
    }
    fn light(&self, _: [i32; 3]) -> i32 {
        15
    }
    fn smokey(&self, _: [i32; 3]) -> bool {
        false
    }
    fn in_tag(&self, _: &str, _: &str, _: &str) -> bool {
        false
    }
}
fn stack(id: &str, components: &[(&str, serde_json::Value)]) -> ItemStack {
    let mut s = ItemStack::new(id, 1);
    for (k, v) in components {
        s.data_mut()
            .set_loot_component(k, &Some(horizon_client::scoreboard::json_to_tag(v)));
    }
    s
}
fn matches(predicate: &serde_json::Value, s: &ItemStack) -> bool {
    adv::item(
        predicate,
        &item_view(s, &std::collections::HashMap::new()),
        &Nowhere,
    )
}

/// Exact components read the item prototype under the patch (#25607): a plain
/// iron sword matches its default `max_damage` and `repair_cost: 0`, and a
/// patched-over value wins over the prototype. The defaults carry the loaded
/// numeric widths (Short/Byte) the predicate's Int values must still match,
/// and an explicit nested field on the live patch (`tracked: true`) survives.
#[test]
fn exact_components_read_prototype_defaults() {
    use horizon_core::nbt::{Compound, Tag};
    let defaults: std::collections::HashMap<String, Compound> = [(
        "minecraft:iron_sword".to_string(),
        [
            ("minecraft:max_damage".into(), Tag::Short(250)),
            ("minecraft:repair_cost".into(), Tag::Byte(0)),
        ]
        .into_iter()
        .collect(),
    )]
    .into_iter()
    .collect();
    let plain = item_view(&ItemStack::new("minecraft:iron_sword", 1), &defaults);
    for (components, want) in [
        (json!({"minecraft:max_damage": 250}), true),
        (json!({"minecraft:repair_cost": 0}), true),
        (json!({"minecraft:max_damage": 251}), false),
    ] {
        let pred = json!({"items": "minecraft:iron_sword", "components": components});
        assert_eq!(adv::item(&pred, &plain, &Nowhere), want, "{components}");
    }
    let patched = stack(
        "minecraft:iron_sword",
        &[("minecraft:max_damage", json!(300))],
    );
    let patched = item_view(&patched, &defaults);
    assert!(!adv::item(
        &json!({"components": {"minecraft:max_damage": 250}}),
        &patched,
        &Nowhere
    ));
    assert!(adv::item(
        &json!({"components": {"minecraft:max_damage": 300}}),
        &patched,
        &Nowhere
    ));
    // An explicit field on the live patch is not flattened by the saved
    // encoder: the same lodestone tracker on both sides still matches.
    let tracker = json!({
        "pos": [1, 64, 2],
        "dimension": "minecraft:overworld",
        "tracked": true,
    });
    let compass = stack(
        "minecraft:compass",
        &[("minecraft:lodestone_tracker", tracker.clone())],
    );
    let compass = item_view(&compass, &defaults);
    assert!(adv::item(
        &json!({"components": {"minecraft:lodestone_tracker": tracker}}),
        &compass,
        &Nowhere
    ));
}

/// `ItemPredicate.test` checks every part it reads: exact `components`
/// (`DataComponentExactPredicate`), `custom_data` given as an object
/// (`NbtPredicate` reads SNBT text or a structured tag) and
/// `stored_enchantments`. Skipping one let a plain stick pass the
/// Dungeons and Taverns chart and enchanted-book checks.
#[test]
fn item_predicates_read_components_custom_data_and_stored_enchantments() {
    let chart = json!({
        "components": {"minecraft:custom_model_data": {"strings": ["dnt:chart"]}},
        "predicates": {"minecraft:custom_data": {"dnt_chart_bundle": false}}
    });
    let model = (
        "minecraft:custom_model_data",
        json!({"strings": ["dnt:chart"]}),
    );
    let map = |bundle: bool| {
        stack(
            "minecraft:filled_map",
            &[
                model.clone(),
                ("minecraft:custom_data", json!({"dnt_chart_bundle": bundle})),
            ],
        )
    };
    assert!(matches(&chart, &map(false)));
    assert!(!matches(&chart, &map(true)));
    assert!(!matches(
        &chart,
        &stack("minecraft:filled_map", std::slice::from_ref(&model))
    ));
    assert!(!matches(&chart, &stack("minecraft:stick", &[])));

    let stored = json!({"predicates": {"minecraft:stored_enchantments": [
        {"enchantments": "minecraft:sharpness", "levels": {"min": 1, "max": 5}}
    ]}});
    let levels = json!({"minecraft:sharpness": 2});
    let book = stack(
        "minecraft:enchanted_book",
        &[("minecraft:stored_enchantments", levels.clone())],
    );
    let sword = stack(
        "minecraft:iron_sword",
        &[("minecraft:enchantments", levels)],
    );
    assert!(matches(&stored, &book));
    assert!(!matches(&stored, &sword));
    assert!(!matches(&stored, &stack("minecraft:stick", &[])));
}
