//! `minecraft:effects` and `minecraft:nbt` of an entity predicate in a loot table.
use super::*;
use serde_json::json;

fn drops(name: &str, predicate: Value, this: &LootEntity) -> bool {
    let root = std::env::temp_dir().join(format!("loot-{name}-{}", std::process::id()));
    let dir = root.join("data/minecraft/loot_table");
    fs::create_dir_all(&dir).unwrap();
    let table = json!({"pools": [{"rolls": 1,
        "condition": {"type": "minecraft:entity_properties", "entity": "this", "predicate": predicate},
        "entries": [{"type": "minecraft:item", "name": "minecraft:stone"}]}]});
    fs::write(dir.join("test.json"), table.to_string()).unwrap();
    fs::write(root.join("items.json"), "{}").unwrap();
    let data = load_test_loot(&root);
    let _ = fs::remove_dir_all(&root);
    let params = EntityLootParams {
        this: this.clone(),
        ..Default::default()
    };
    !data
        .roll_entity("minecraft:test", &mut LegacyRandom::new(1), &params)
        .is_empty()
}

#[test]
fn a_drop_can_ask_for_an_entitys_effects() {
    let cow = LootEntity {
        effects: vec![LootEffect {
            id: "minecraft:oozing".into(),
            amplifier: 1,
            duration: 200,
            ambient: false,
            visible: true,
        }],
        ..LootEntity::new("minecraft:cow")
    };
    let asked = |want: Value| drops("effects", json!({"minecraft:effects": want}), &cow);
    for (want, expected) in [
        (json!({}), true),
        (json!({"minecraft:oozing": {}}), true),
        (json!({"oozing": {}}), true),
        (json!({"minecraft:weaving": {}}), false),
        (
            json!({"minecraft:oozing": {}, "minecraft:weaving": {}}),
            false,
        ),
        (json!({"minecraft:oozing": {"amplifier": 1}}), true),
        (
            json!({"minecraft:oozing": {"amplifier": {"min": 2}}}),
            false,
        ),
        (
            json!({"minecraft:oozing": {"duration": {"max": 200}}}),
            true,
        ),
        (
            json!({"minecraft:oozing": {"duration": {"max": 199}}}),
            false,
        ),
        (
            json!({"minecraft:oozing": {"ambient": false, "visible": true}}),
            true,
        ),
        (json!({"minecraft:oozing": {"ambient": true}}), false),
        (json!({"minecraft:oozing": {"visible": false}}), false),
    ] {
        assert_eq!(asked(want.clone()), expected, "{want}");
    }
}

#[test]
fn a_drop_can_ask_for_an_entitys_nbt() {
    let saved = Tag::compound([
        ("Health", Tag::Float(0f32.to_bits())),
        (
            "Tags",
            Tag::List(vec![Tag::String("boss".into()), Tag::String("old".into())]),
        ),
    ]);
    let cow = LootEntity {
        nbt: Some(saved),
        ..LootEntity::new("minecraft:cow")
    };
    for (want, expected) in [
        ("{}", true),
        (r#"{Tags:["boss"]}"#, true),
        (r#"{Tags:["old"],Health:0f}"#, true),
        (r#"{Tags:["new"]}"#, false),
        ("{Health:0d}", false),
    ] {
        assert_eq!(
            drops("nbt", json!({"minecraft:nbt": want}), &cow),
            expected,
            "{want}"
        );
    }
}
