use super::*;
use serde_json::{Value, json};

#[test]
fn lenient_lang_files_load_enchantment_names_with_vanilla_precedence() {
    let root = std::env::temp_dir().join(format!(
        "horizon_enchant_lenient_lang_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let write_raw = |rel: &str, body: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
    };
    let definition = |description: Value| {
        serde_json::to_string(&json!({
            "description": description,
            "supported_items": "#minecraft:enchantable/sword",
            "weight": 5,
            "max_level": 1,
            "min_cost": {"base": 1, "per_level_above_first": 10},
            "max_cost": {"base": 50, "per_level_above_first": 10},
            "anvil_cost": 1,
            "slots": ["mainhand"],
        }))
        .unwrap()
    };
    write_raw(
        "data/minecraft/enchantment/mending.json",
        &definition(json!({"translate": "enchantment.minecraft.mending"})),
    );
    write_raw(
        "data/harvestmod/enchantment/scythe.json",
        &definition(json!({"translate": "enchantment.harvestmod.scythe"})),
    );
    write_raw(
        "data/harvestmod/enchantment/rank.json",
        &definition(json!({"translate": "enchantment.harvestmod.rank"})),
    );
    // Lenient vanilla en_us.json: `#` comment and `%d` format specifier.
    write_raw(
        "assets/minecraft/lang/en_us.json",
        "# vanilla comment\n{\"enchantment.minecraft.mending\": \"Mending %d\"}\n",
    );
    // Lenient mod en_us.json: `//` comment, unquoted value, `%d` format, and a clash on vanilla's key.
    write_raw(
        "assets/harvestmod/lang/en_us.json",
        "// mod comment\n{\n  \"enchantment.minecraft.mending\": \"Mod Mending\",\n  \"enchantment.harvestmod.scythe\": \"Scythe %d\",\n  \"enchantment.harvestmod.rank\": 42\n}\n",
    );
    write_raw("items.json", "{}");
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let loaded = Enchantments::load(&root, &defaults).unwrap();
    // Vanilla wins a clash and rewrites `%d` to `%s`.
    assert_eq!(
        loaded.get("minecraft:mending").unwrap().description,
        "Mending %s"
    );
    // Mod's lenient entries load with `%d` rewritten and numeric value converted.
    assert_eq!(
        loaded.get("harvestmod:scythe").unwrap().description,
        "Scythe %s"
    );
    assert_eq!(loaded.get("harvestmod:rank").unwrap().description, "42");
    std::fs::remove_dir_all(root).unwrap();
}
