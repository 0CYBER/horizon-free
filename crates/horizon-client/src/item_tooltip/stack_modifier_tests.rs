use horizon_client::items::ItemStack;

#[test]
fn tooltip_attributes_come_from_the_stack() {
    let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
    let attack = horizon_core::nbt::Tag::compound([
        (
            "type",
            horizon_core::nbt::Tag::String("minecraft:attack_damage".into()),
        ),
        (
            "id",
            horizon_core::nbt::Tag::String("minecraft:test".into()),
        ),
        ("amount", horizon_core::nbt::Tag::Double(5.0f64.to_bits())),
        (
            "operation",
            horizon_core::nbt::Tag::String("add_value".into()),
        ),
        ("slot", horizon_core::nbt::Tag::String("mainhand".into())),
    ]);
    sword.data_mut().set_other(
        "minecraft:attribute_modifiers",
        Some(horizon_core::nbt::Tag::List(vec![attack])),
    );
    let modifiers = sword.default_attribute_modifiers_or(&[]);
    assert_eq!(modifiers.len(), 1);
    assert_eq!(modifiers[0].attribute, "minecraft:attack_damage");
    assert_eq!(modifiers[0].amount, 5.0);
    sword.data_mut().set_other(
        "!minecraft:attribute_modifiers",
        Some(horizon_core::nbt::Tag::compound(Vec::<(
            &str,
            horizon_core::nbt::Tag,
        )>::new())),
    );
    assert!(sword.default_attribute_modifiers_or(&[]).is_empty());
}
