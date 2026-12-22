use super::*;

pub(super) fn catalog() -> Items {
    prepare_stack_boundary_tests();
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!(
        "horizon-api-limits-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("items.json"), r#"{
            "minecraft:stick":{"minecraft:max_stack_size":64},
            "minecraft:iron_sword":{"minecraft:max_stack_size":1,"minecraft:max_damage":10,"minecraft:damage":7},
            "minecraft:diamond_sword":{"minecraft:max_stack_size":1,"minecraft:max_damage":100,"minecraft:damage":0}
        }"#).unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let items = Items::catalog(&root, &horizon_world::loot::PackOverlay::NONE, &defaults).unwrap();
    std::fs::remove_dir_all(root).unwrap();
    items
}

/// Vanilla stores damage above the maximum; only writes refuse it. Reads see the stack.
#[test]
fn a_write_refuses_damage_over_the_maximum_a_read_takes() {
    let items = catalog();
    let mut over = ApiStack::of(mod_api::__private::item_key("minecraft:iron_sword").unwrap());
    over.set_damage(1000);
    assert_eq!(
        over.try_into_engine(&items),
        Err(StackWriteError::DamageExceeded { maximum: 10 })
    );
    let read = stack_value(&over).unwrap();
    let definition = items.items.get("minecraft:iron_sword");
    assert_eq!(read.effective_damage(definition), 1000);
    assert!(horizon_client::stations::is_damageable(&items, &read));
}

#[test]
fn strict_damage_limits_include_zero_inheritance_removal_and_nbt_int_range() {
    let mut items = catalog();
    let key = |id| mod_api::__private::item_key(id).unwrap();
    let plain = ApiStack::of(key("minecraft:stick"));
    assert!(plain.try_into_engine(&items).is_ok());
    let mut explicit = plain.clone();
    explicit.set_damage(0);
    let engine = explicit.try_into_engine(&items).unwrap();
    assert!(engine.carries_component(None, "minecraft:damage"));
    assert_eq!(
        horizon_items::item_data::encode_components(&engine)
            .unwrap()
            .get("minecraft:damage"),
        Some(&Tag::Int(0))
    );
    explicit.set_damage(u32::MAX);
    assert_eq!(
        explicit.try_into_engine(&items),
        Err(StackWriteError::DamageExceeded { maximum: 0 })
    );

    let inherited = ApiStack::of(key("minecraft:iron_sword"));
    let definition = items.items.get("minecraft:iron_sword").unwrap();
    assert_eq!(
        inherited
            .try_into_engine(&items)
            .unwrap()
            .effective_damage(Some(definition)),
        7
    );
    let mut lower = inherited.clone();
    lower
        .set_components([(JavaString::from("minecraft:max_damage"), Tag::Int(5))].into())
        .unwrap();
    assert_eq!(
        lower.try_into_engine(&items),
        Err(StackWriteError::DamageExceeded { maximum: 5 })
    );
    let mut removed = inherited;
    removed
        .set_components(
            [(
                JavaString::from("!minecraft:max_damage"),
                Tag::Compound(Default::default()),
            )]
            .into(),
        )
        .unwrap();
    assert_eq!(
        removed.try_into_engine(&items),
        Err(StackWriteError::DamageExceeded { maximum: 0 })
    );
    removed.clear_damage();
    let engine = removed.try_into_engine(&items).unwrap();
    assert_eq!(engine.max_damage(Some(definition)), 0);
    assert_eq!(engine.effective_damage(Some(definition)), 0);
    removed.set_damage(0);
    assert!(removed.try_into_engine(&items).is_ok());

    std::sync::Arc::make_mut(&mut items.items)
        .get_mut("minecraft:diamond_sword")
        .unwrap()
        .max_damage = u32::MAX;
    let mut oversized = ApiStack::of(key("minecraft:diamond_sword"));
    oversized.set_damage(u32::MAX);
    assert_eq!(
        oversized.try_into_engine(&items),
        Err(StackWriteError::InvalidComponents {
            reason: mod_api::StackError::InvalidDamage
        })
    );
}

#[test]
fn stack_maximum_respects_the_vanilla_codec_range() {
    let items = catalog();
    let key = mod_api::__private::item_key("minecraft:stick").unwrap();
    for maximum in [i32::MIN, -1, 0, 100, i32::MAX] {
        let mut stack = ApiStack::of(key);
        stack
            .set_components(
                [(
                    JavaString::from("minecraft:max_stack_size"),
                    Tag::Int(maximum),
                )]
                .into(),
            )
            .unwrap();
        assert_eq!(
            stack.try_into_engine(&items),
            Err(StackWriteError::InvalidMaximum),
            "maximum {maximum}"
        );
    }
    for maximum in [1, 99] {
        let mut stack = ApiStack::new(key, maximum).unwrap();
        stack
            .set_components(
                [(
                    JavaString::from("minecraft:max_stack_size"),
                    Tag::Int(maximum as i32),
                )]
                .into(),
            )
            .unwrap();
        assert_eq!(stack.try_into_engine(&items).unwrap().count, maximum);
    }
}

#[test]
fn production_snapshots_preserve_component_corpus_contents() {
    let items = catalog();
    let cases = [
        ("minecraft:iron_sword", None),
        (
            "minecraft:iron_sword",
            Some(Tag::compound([("minecraft:damage", Tag::Int(0))])),
        ),
        (
            "minecraft:iron_sword",
            Some(Tag::compound([("minecraft:damage", Tag::Int(5))])),
        ),
        (
            "minecraft:iron_sword",
            Some(Tag::compound([(
                "!minecraft:damage",
                Tag::Compound(Default::default()),
            )])),
        ),
        (
            "minecraft:stick",
            Some(Tag::compound([(
                "minecraft:custom_name",
                Tag::String("Named".into()),
            )])),
        ),
        (
            "minecraft:stick",
            Some(Tag::compound([(
                "minecraft:custom_data",
                Tag::compound([
                    ("list", Tag::List(vec![Tag::Int(3), Tag::Int(7)])),
                    ("bytes", Tag::ByteArray(vec![1, 2, 3])),
                ]),
            )])),
        ),
        (
            "minecraft:iron_sword",
            Some(Tag::compound([("minecraft:max_stack_size", Tag::Int(1))])),
        ),
        (
            "minecraft:stick",
            Some(Tag::compound([("minecraft:max_stack_size", Tag::Int(99))])),
        ),
        (
            "minecraft:stick",
            Some(Tag::compound([(
                "!minecraft:max_stack_size",
                Tag::Compound(Default::default()),
            )])),
        ),
        (
            "minecraft:stick",
            Some(Tag::compound([(
                "minecraft:container",
                Tag::List(vec![Tag::compound([
                    ("slot", Tag::Int(0)),
                    (
                        "item",
                        Tag::compound([
                            ("id", Tag::String("minecraft:stick".into())),
                            ("count", Tag::Int(2)),
                        ]),
                    ),
                ])]),
            )])),
        ),
        (
            "minecraft:stick",
            Some(Tag::compound([(
                "minecraft:enchantments",
                Tag::compound([("minecraft:sharpness", Tag::Int(2))]),
            )])),
        ),
    ];
    for (item, patch) in cases {
        let (damage, extra) = horizon_items::item_data::decode_components(patch.as_ref());
        let original = EngineStack {
            damage,
            extra,
            ..EngineStack::new(item, 1)
        };
        // The engine's canonical component codec is independent of the snapshot adapter.
        let expected = horizon_items::item_data::encode_extra_components(&original);
        let api = original.try_into_api().unwrap();
        assert_eq!(
            api.components()
                .map(|components| Tag::Compound(components.as_nbt().clone())),
            expected,
            "read {patch:?}"
        );
        let back = api.try_into_engine(&items).unwrap();
        assert_eq!(
            horizon_items::item_data::encode_components(&original),
            horizon_items::item_data::encode_components(&back),
            "write {patch:?}"
        );
        assert_eq!(original, back, "round trip {patch:?}");
    }
}

#[test]
fn durability_and_stackability_are_mutually_exclusive() {
    let items = catalog();
    let mut stick = ApiStack::of(mod_api::__private::item_key("minecraft:stick").unwrap());
    stick
        .set_components([(JavaString::from("minecraft:max_damage"), Tag::Int(10))].into())
        .unwrap();
    assert_eq!(
        stick.try_into_engine(&items),
        Err(StackWriteError::StackableDamageable)
    );
    let mut sword = ApiStack::of(mod_api::__private::item_key("minecraft:iron_sword").unwrap());
    sword
        .set_components([(JavaString::from("minecraft:max_stack_size"), Tag::Int(2))].into())
        .unwrap();
    assert_eq!(
        sword.try_into_engine(&items),
        Err(StackWriteError::StackableDamageable)
    );
    stick
        .set_components(
            [
                (JavaString::from("minecraft:max_damage"), Tag::Int(10)),
                (JavaString::from("minecraft:max_stack_size"), Tag::Int(1)),
            ]
            .into(),
        )
        .unwrap();
    assert!(stick.try_into_engine(&items).is_ok());
    sword
        .set_components(
            [
                (JavaString::from("minecraft:max_stack_size"), Tag::Int(2)),
                (
                    JavaString::from("!minecraft:max_damage"),
                    Tag::Compound(Default::default()),
                ),
            ]
            .into(),
        )
        .unwrap();
    sword.clear_damage();
    assert!(sword.try_into_engine(&items).is_ok());
}

#[test]
fn removed_stack_maximum_uses_the_absent_component_limit_of_one() {
    let items = catalog();
    let mut stack =
        ApiStack::new(mod_api::__private::item_key("minecraft:stick").unwrap(), 2).unwrap();
    stack
        .set_components(
            [(
                JavaString::from("!minecraft:max_stack_size"),
                Tag::Compound(Default::default()),
            )]
            .into(),
        )
        .unwrap();
    assert_eq!(
        stack.try_into_engine(&items),
        Err(StackWriteError::CountExceeded { maximum: 1 })
    );
    stack.set_count(1).unwrap();
    assert!(!stack.try_into_engine(&items).unwrap().carries_component(
        items.items.get("minecraft:stick"),
        "minecraft:max_stack_size"
    ));
}

#[test]
fn damage_only_snapshots_preserve_presence_without_an_opaque_patch() {
    catalog();
    for damage in [0, 5] {
        let (damage, extra) =
            horizon_items::item_data::decode_components(Some(&Tag::compound([(
                "minecraft:damage",
                Tag::Int(damage),
            )])));
        let engine = EngineStack {
            damage,
            extra,
            ..EngineStack::new("minecraft:iron_sword", 1)
        };
        let api = engine.try_into_api().unwrap();
        assert_eq!(api.damage_component(), Some(damage));
        assert!(api.components().is_none());
    }
}
