use super::*;
use horizon_core::nbt::Tag;
use horizon_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs, LoopSide};

fn load() -> LoadContext {
    LoadContext::new(
        DataLoadOrigin::ServerDataLoad,
        std::sync::Arc::new(LoadInputs::new(Default::default(), Default::default())),
        [],
    )
}

fn parse(source: &str, items: &Items) -> Ingredient {
    Ingredient::parse(&serde_json::from_str(source).unwrap(), items).unwrap()
}

fn resources() -> Items {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources"),
    );
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    Items::catalog(&root, &horizon_world::loot::PackOverlay::NONE, &defaults).unwrap()
}

fn assert_valid_sibling_crafts(
    invalid: serde_json::Value,
    items: &Items,
    load: &LoadContext,
    context: &horizon_world::native_load_context::LoopContext,
) {
    use serde_json::json;
    let recipe = |ingredient| json!({"type":"minecraft:crafting_shapeless","ingredients":[ingredient],"result":{"id":"minecraft:diamond"}});
    let recipes = crate::crafting::Recipes::from_sources(
        &std::env::temp_dir(),
        items,
        &horizon_world::loot::PackOverlay::NONE,
        vec![
            ("fixture:invalid".into(), recipe(invalid)),
            ("fixture:valid".into(), recipe(json!("minecraft:stick"))),
        ],
        load,
    )
    .unwrap();
    assert_eq!(recipes.crafting.len(), 1);
    assert!(
        recipes
            .craft(context, &[Some(ItemStack::new("minecraft:stick", 1))], 1)
            .is_some()
    );
    assert!(
        recipes
            .craft(context, &[Some(ItemStack::new("minecraft:paper", 1))], 1)
            .is_none()
    );
}

fn paper_component(id: &str, payload: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"type":"neoforge:components","items":"minecraft:paper","components":{id:payload},"strict":true})
}

fn assert_invalid_components(
    id: &str,
    malformed: impl IntoIterator<Item = serde_json::Value>,
    items: &Items,
    load: &LoadContext,
    context: &horizon_world::native_load_context::LoopContext,
) {
    use serde_json::json;
    for payload in [json!(null), json!(false), json!(true), json!(0), json!([])]
        .into_iter()
        .chain(malformed)
    {
        // Recipe keys are a list codec: the empty list is a valid value.
        if id == "minecraft:recipes" && payload == json!([]) {
            continue;
        }
        let ingredient = paper_component(id, payload);
        let Err(error) = components::validate_recipe_components(&ingredient, items) else {
            panic!("expected malformed {id}: {ingredient}");
        };
        assert!(error.contains(id), "{error}");
        assert_valid_sibling_crafts(ingredient, items, load, context);
    }
    for value in [
        Tag::End,
        Tag::Byte(0),
        Tag::List(vec![]),
        Tag::String(horizon_core::nbt::JavaString(vec![0xd800])),
    ] {
        if id == "minecraft:recipes" && value == Tag::List(vec![]) {
            continue;
        }
        let rule = IngredientRule::Components {
            patch: horizon_core::nbt::Compound::from([(id.into(), value)]),
            removed: vec![],
            strict: false,
        };
        let Err(error) = components::validate(&rule, items) else {
            panic!("expected malformed direct NBT for {id}");
        };
        assert!(error.contains(id), "{error}");
    }
}

/// Check strict, loose and absent components. Return the two inherited rules and
/// the raw value so each family can exercise its own overrides and removals.
fn assert_component_matching(
    id: &str,
    valid: serde_json::Value,
    items: &mut Items,
    context: &horizon_world::native_load_context::LoopContext,
    extra_invalid: impl IntoIterator<Item = Tag>,
) -> (Ingredient, Ingredient, Tag) {
    use serde_json::json;
    let source = |payload| paper_component(id, payload);
    let strict = Ingredient::parse(&source(valid.clone()), items).unwrap();
    let mut loose_source = source(valid.clone());
    loose_source["strict"] = json!(false);
    let loose = Ingredient::parse(&loose_source, items).unwrap();
    for malformed in [Tag::End, Tag::Byte(0), Tag::List(vec![])]
        .into_iter()
        .chain(extra_invalid)
    {
        let mut candidate = ItemStack::new("minecraft:paper", 1);
        candidate.data_mut().set_other(id, Some(malformed));
        assert!(!loose.test_in(context, &candidate), "{id}");
    }
    let removal_id = format!("!{id}");
    let absence_source = json!({"type":"neoforge:components","items":"minecraft:paper","components":{removal_id:{}}});
    let absent = Ingredient::parse(&absence_source, items).unwrap();
    let mut paper = ItemStack::new("minecraft:paper", 1);
    assert!(!strict.test_in(context, &paper));
    assert!(absent.test_in(context, &paper));
    let patch =
        crate::json_nbt::json_to_compound(source(valid.clone())["components"].as_object().unwrap())
            .unwrap();
    let raw = patch.values().next().unwrap().clone();
    paper.data_mut().set_other(id, Some(raw.clone()));
    assert!(strict.test_in(context, &paper));
    assert!(!absent.test_in(context, &paper));
    paper
        .data_mut()
        .set_other("minecraft:custom_data", Some(Tag::Int(1)));
    assert!(!strict.test_in(context, &paper));
    assert!(loose.test_in(context, &paper));
    items.component_defaults = std::sync::Arc::new(std::collections::HashMap::from([(
        "minecraft:paper".into(),
        patch,
    )]));
    let inherited = Ingredient::parse(&source(valid), items).unwrap();
    let inherited_absent = Ingredient::parse(&absence_source, items).unwrap();
    (inherited, inherited_absent, raw)
}

mod families {
    use super::*;
    include!(concat!(
        env!("OUT_DIR"),
        "/builtin_ingredient_test_modules.rs"
    ));
}
