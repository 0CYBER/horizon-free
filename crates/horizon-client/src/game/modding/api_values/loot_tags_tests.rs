struct TestTags;
impl engine::LootTags for TestTags {
    fn members(&self, _: &str, _: &str) -> Vec<String> {
        Vec::new()
    }
}

struct TagReader;
#[mod_api::__subscriptions]
impl Hooks for TagReader {
    fn loot_function(&self, event: &mut LootFunctionEvent<'_>) {
        let tag = event
            .tags
            .key(&mod_api::Identifier::parse("test:ingredients").unwrap())
            .unwrap();
        let members = event.tags.items(tag).unwrap();
        assert!(matches!(
            event.tags.lookup_items(tag),
            mod_api::ItemTagLookup::Members(keys) if keys == members
        ));
        // The reverse read agrees with `is_in_tag`: the tag is listed exactly when it holds.
        let in_tag = event.tags.is_in_tag(event.stack.item, tag) == Some(true);
        assert_eq!(
            event
                .tags
                .item_tags(event.stack.item)
                .map(|tags| tags.contains(&tag)),
            Some(in_tag)
        );
        event.stack.count = if in_tag {
            assert_eq!(
                members
                    .iter()
                    .map(|key| mod_api::__private::item_key_id(*key).unwrap())
                    .collect::<Vec<_>>(),
                ["minecraft:potion", "minecraft:stick"]
            );
            2
        } else {
            assert!(members.is_empty());
            0
        };
    }
    fn loot_condition(&self, event: &mut mod_api::LootConditionEvent<'_>) {
        let tag = event
            .tags
            .key(&mod_api::Identifier::parse("test:ingredients").unwrap())
            .unwrap();
        let stick = mod_api::__private::item_key("minecraft:stick").unwrap();
        event.holds = event.tags.is_in_tag(stick, tag).unwrap();
        let missing = event
            .tags
            .key(&mod_api::Identifier::parse("test:missing").unwrap())
            .unwrap();
        assert_eq!(event.tags.is_in_tag(stick, missing), Some(false));
        assert_eq!(
            event.tags.lookup_items(missing),
            mod_api::ItemTagLookup::Missing
        );
        assert!(event.tags.items(missing).unwrap().is_empty());
    }
}

#[test]
fn loot_callbacks_read_current_membership_and_order_after_tag_reload() {
    use horizon_items::items::{Items, TagRegistry};
    use std::collections::HashMap;
    super::super::prepare_stack_boundary_tests();
    let mut items = Items::for_tests(HashMap::new());
    with_mods(
        vec![ModEntry::new("tag_reader", Box::new(TagReader))].into(),
        || {
            for (members, expected_count, expected_holds) in [
                (
                    vec!["minecraft:potion".to_owned(), "minecraft:stick".to_owned()],
                    2,
                    true,
                ),
                (Vec::new(), 0, false),
            ] {
                items.set_tags(
                    TagRegistry::Item,
                    HashMap::from([("test:ingredients".into(), members)]),
                );
                let mut value = stack();
                let mut holds = false;
                dispatch_loot_function(
                    "test:count",
                    &serde_json::Value::Null,
                    &context(),
                    &mut value,
                    &items,
                );
                dispatch_loot_condition(
                    "test:member",
                    &serde_json::Value::Null,
                    &context(),
                    &mut holds,
                    &items,
                );
                assert_eq!(value.count, expected_count);
                assert_eq!(holds, expected_holds);
            }
        },
    );
}

#[test]
fn loot_tags_lists_bound_tag_names_including_empty_without_interning() {
    use horizon_items::items::{Items, TagRegistry};
    use mod_api::Tags;
    use std::collections::HashMap;

    let populated = "test:loot_bound_populated";
    let empty = "test:loot_bound_empty";
    let mut items = Items::for_tests(HashMap::new());
    items.set_tags(
        TagRegistry::Item,
        HashMap::from([
            (populated.into(), vec!["minecraft:stick".into()]),
            (empty.into(), Vec::new()),
        ]),
    );
    let view = crate::game::loot_tags::LootTags(&items);
    let id = |s: &str| mod_api::Identifier::parse(s).unwrap();
    assert_eq!(view.item_tag_names(), Some(vec![id(empty), id(populated)]));
    assert_eq!(
        crate::game::loot_tags::LootTags(&TestTags).item_tag_names(),
        None
    );
}

#[test]
fn loot_lookups_use_only_successfully_bound_tags() {
    use mod_api::{BlockTagLookup, FluidTagLookup, ItemTagLookup, Tags};
    super::super::prepare_stack_boundary_tests();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("items.json"),
        r#"{"minecraft:stick":{},"minecraft:dirt":{}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("command-registries.json"),
        r#"{"by_registry":{"minecraft:block":{"ids":[]},"minecraft:fluid":{"ids":[]}}}"#,
    )
    .unwrap();
    for kind in ["item", "block", "fluid"] {
        let tags = root.join("data/demo/tags").join(kind);
        std::fs::create_dir_all(&tags).unwrap();
        for (name, json) in [
            ("bad", r#"{"values":["demo:absent"]}"#),
            ("parent", r##"{"values":["#demo:bad"]}"##),
            ("cycle", r##"{"values":["#demo:cycle"]}"##),
            (
                "optional",
                r#"{"values":[{"id":"demo:absent","required":false}]}"#,
            ),
            ("empty", r#"{"values":[]}"#),
        ] {
            std::fs::write(tags.join(format!("{name}.json")), json).unwrap();
        }
    }
    std::fs::write(
        root.join("data/demo/tags/item/ordered.json"),
        r##"{"values":["minecraft:stick","#demo:empty","minecraft:dirt","minecraft:stick"]}"##,
    )
    .unwrap();
    let defaults = horizon_world::item_defaults::read(root).unwrap();
    let data = engine::LootData::load(root, &engine::PackOverlay::NONE, &defaults).unwrap();
    let tags = crate::game::loot_tags::LootTags(&data);
    let id = |name| mod_api::Identifier::parse(name).unwrap();
    let ordered = tags.key(&id("demo:ordered")).unwrap();
    assert_eq!(
        tags.lookup_items(ordered),
        ItemTagLookup::Members(vec![
            mod_api::__private::item_key("minecraft:stick").unwrap(),
            mod_api::__private::item_key("minecraft:dirt").unwrap(),
        ])
    );
    for name in ["demo:bad", "demo:parent", "demo:cycle", "demo:never"] {
        let key = tags.key(&id(name)).unwrap();
        assert_eq!(tags.lookup_items(key), ItemTagLookup::Missing);
        assert_eq!(tags.lookup_blocks(key), BlockTagLookup::Missing);
        assert_eq!(tags.lookup_fluids(key), FluidTagLookup::Missing);
        assert_eq!(tags.items(key), Some(vec![]));
        assert!(!tags.item_tag_names().unwrap().contains(&id(name)));
    }
    for name in ["demo:optional", "demo:empty"] {
        let key = tags.key(&id(name)).unwrap();
        assert_eq!(tags.lookup_items(key), ItemTagLookup::Members(vec![]));
        assert_eq!(tags.lookup_blocks(key), BlockTagLookup::Members(vec![]));
        assert_eq!(tags.lookup_fluids(key), FluidTagLookup::Members(vec![]));
        assert!(tags.item_tag_names().unwrap().contains(&id(name)));
    }
}

#[test]
fn type_tag_reads_are_unavailable_without_registry_exports() {
    super::super::prepare_stack_boundary_tests();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("items.json"), "{}").unwrap();
    let data = dir.path().join("data/demo");
    std::fs::create_dir_all(data.join("tags/entity_type")).unwrap();
    std::fs::create_dir_all(data.join("tags/block_entity_type")).unwrap();
    std::fs::write(
        data.join("tags/entity_type/undead.json"),
        br#"{"values":["demo:zombie"]}"#,
    )
    .unwrap();
    std::fs::write(
        data.join("tags/block_entity_type/machines.json"),
        br#"{"values":["demo:furnace"]}"#,
    )
    .unwrap();
    let defaults = horizon_world::item_defaults::read(dir.path()).unwrap();
    let loot_data = horizon_world::loot::LootData::load(
        dir.path(),
        &horizon_world::loot::PackOverlay::NONE,
        &defaults,
    )
    .unwrap();
    use mod_api::Tags;
    let view = crate::game::loot_tags::LootTags(&loot_data);
    let key = view
        .key(&mod_api::Identifier::parse("demo:unknown").unwrap())
        .unwrap();
    assert_eq!(
        view.lookup_blocks(key),
        mod_api::BlockTagLookup::Unavailable
    );
    assert_eq!(
        view.lookup_fluids(key),
        mod_api::FluidTagLookup::Unavailable
    );
    assert_eq!(
        crate::game::loot_tags::LootTags(&TestTags).lookup_items(key),
        mod_api::ItemTagLookup::Unavailable
    );
    assert_eq!(view.entity_type_tags("demo:zombie"), None);
    assert_eq!(view.block_entity_type_tags("demo:furnace"), None);
}

#[test]
fn loot_callbacks_read_bound_damage_type_tags() {
    use std::sync::{Arc, Mutex};

    struct DamageTagReader(Arc<Mutex<Vec<[Option<bool>; 4]>>>);
    #[mod_api::__subscriptions]
    impl Hooks for DamageTagReader {
        fn loot_function(&self, event: &mut LootFunctionEvent<'_>) {
            let hot = event
                .tags
                .key(&mod_api::Identifier::parse("demo:hot").unwrap())
                .unwrap();
            let missing = event
                .tags
                .key(&mod_api::Identifier::parse("demo:missing").unwrap())
                .unwrap();
            self.0.lock().unwrap().push([
                event.tags.damage_type_in_tag("demo:shock", hot),
                event.tags.damage_type_in_tag("demo:chill", hot),
                event.tags.damage_type_in_tag("demo:shock", missing),
                event.tags.damage_type_in_tag("demo:unknown", hot),
            ]);
        }
    }

    super::super::prepare_stack_boundary_tests();
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data/demo");
    std::fs::write(
        dir.path().join("damage-catalog.json"),
        serde_json::json!({"data_version": horizon_world::DATA_VERSION, "types": []}).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(data.join("damage_type")).unwrap();
    std::fs::create_dir_all(data.join("tags/damage_type")).unwrap();
    std::fs::write(dir.path().join("items.json"), "{}").unwrap();
    std::fs::write(
        dir.path().join("entity-types.json"),
        br#"{"demo:zombie":{}}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("registries.json"),
        br#"{"minecraft:block_entity_type":{"entries":{"demo:furnace":{}}}}"#,
    )
    .unwrap();
    std::fs::write(
        data.join("damage_type/shock.json"),
        br#"{"message_id":"demo.shock","scaling":"never","exhaustion":0.0}"#,
    )
    .unwrap();
    std::fs::write(
        data.join("damage_type/chill.json"),
        br#"{"message_id":"demo.chill","scaling":"never","exhaustion":0.0}"#,
    )
    .unwrap();
    std::fs::write(
        data.join("tags/damage_type/hot.json"),
        br#"{"values":["demo:shock",{"id":"demo:unknown","required":false}]}"#,
    )
    .unwrap();
    std::fs::write(
        data.join("tags/damage_type/mixed.json"),
        br#"{"values":["demo:shock","demo:unknown"]}"#,
    )
    .unwrap();
    std::fs::create_dir_all(data.join("tags/entity_type")).unwrap();
    std::fs::create_dir_all(data.join("tags/block_entity_type")).unwrap();
    std::fs::write(
        data.join("tags/entity_type/undead.json"),
        br#"{"values":["demo:zombie",{"id":"demo:absent","required":false}]}"#,
    )
    .unwrap();
    std::fs::write(
        data.join("tags/block_entity_type/machines.json"),
        br#"{"values":["demo:furnace",{"id":"demo:absent","required":false}]}"#,
    )
    .unwrap();
    let defaults = horizon_world::item_defaults::read(dir.path()).unwrap();
    let loot_data = horizon_world::loot::LootData::load(
        dir.path(),
        &horizon_world::loot::PackOverlay::NONE,
        &defaults,
    )
    .unwrap();

    use mod_api::Tags;
    let view = crate::game::loot_tags::LootTags(&loot_data);
    let id = |s: &str| mod_api::Identifier::parse(s).unwrap();
    let listed = |keys: Option<Vec<mod_api::TagKey>>| {
        keys.map(|keys| {
            keys.into_iter()
                .map(|tag| view.name(tag).unwrap())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(
        listed(view.entity_type_tags("demo:zombie")),
        Some(vec![id("demo:undead")])
    );
    assert_eq!(listed(view.entity_type_tags("demo:cow")), Some(vec![]));
    assert_eq!(
        listed(view.block_entity_type_tags("demo:furnace")),
        Some(vec![id("demo:machines")])
    );
    assert_eq!(
        listed(view.block_entity_type_tags("demo:hopper")),
        Some(vec![])
    );
    // Unknown optional members are not resolved, and an unknown requested type
    // has no tags rather than no data.
    assert!(!loot_data.in_tag("entity_type", "demo:undead", "demo:absent"));
    assert!(!loot_data.in_tag("block_entity_type", "demo:machines", "demo:absent"));
    assert_eq!(listed(view.entity_type_tags("demo:absent")), Some(vec![]));
    assert_eq!(
        listed(view.block_entity_type_tags("demo:absent")),
        Some(vec![])
    );
    use horizon_world::loot::{LootTags, PackOverlay};
    assert_eq!(
        loot_data.damage_type_in_tag("demo:shock", "demo:mixed"),
        Some(false)
    );
    let frozen =
        horizon_world::damage_source::Catalog::load(dir.path(), &PackOverlay::NONE).unwrap();
    std::fs::remove_dir_all(&data).unwrap();
    let reloaded = horizon_world::loot::LootData::load_with_damage(
        dir.path(),
        &PackOverlay::NONE,
        &defaults,
        Some(frozen.reload_tags(dir.path(), &PackOverlay::NONE).unwrap()),
    )
    .unwrap();
    assert_eq!(
        reloaded.damage_type_in_tag("demo:shock", "demo:hot"),
        Some(false)
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    with_mods(
        vec![ModEntry::new(
            "damage_tag_reader",
            Box::new(DamageTagReader(seen.clone())),
        )]
        .into(),
        || {
            let mut value = stack();
            dispatch_loot_function(
                "demo:read",
                &serde_json::Value::Null,
                &context(),
                &mut value,
                &loot_data,
            );
            dispatch_loot_function(
                "demo:read",
                &serde_json::Value::Null,
                &context(),
                &mut value,
                &TestTags,
            );
        },
    );
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            [Some(true), Some(false), Some(false), None],
            [None, None, None, None],
        ]
    );
}
