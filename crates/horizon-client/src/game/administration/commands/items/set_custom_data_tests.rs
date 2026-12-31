use super::*;

#[test]
fn merging_an_empty_tag_into_a_stack_without_custom_data_adds_no_component() {
    let mut stack = ItemStack::new("minecraft:stick", 1);
    set_custom_data(&mut stack, &Tag::Compound(Default::default()));
    let saved = horizon_client::item_data::encode_components(&stack);
    assert!(saved.is_none_or(|c| c.get("minecraft:custom_data").is_none()));
}

/// A number typed in a command keeps the type it was typed with; one in a modifier's file gets
/// the smallest type that holds it, as vanilla reads its JSON.
#[test]
fn a_tag_typed_in_a_command_keeps_its_number_types() {
    let snbt = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let typed = snbt(r#"{type:"minecraft:set_custom_data",tag:{a:1,b:1b,c:{d:0.5}}}"#);
    let json = horizon_client::scoreboard::tag_to_json(&typed);
    let read = |json: &serde_json::Value, snbt: Option<&Tag>| {
        custom_data_tag(ItemModifier { json, snbt }.field("tag"))
    };
    assert_eq!(read(&json, Some(&typed)), snbt("{a:1,b:1b,c:{d:0.5}}"));
    assert_eq!(read(&json, None), snbt("{a:1b,b:1b,c:{d:0.5f}}"));
    // Text is SNBT either way.
    let text = snbt(r#"{tag:"{a:1}"}"#);
    let json = horizon_client::scoreboard::tag_to_json(&text);
    assert_eq!(read(&json, Some(&text)), snbt("{a:1}"));
    assert_eq!(read(&json, None), snbt("{a:1}"));
}
