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
    let defaults = horizon_world::item_defaults::read(dir.path()).unwrap();
    let loot_data = horizon_world::loot::LootData::load(
        dir.path(),
        &horizon_world::loot::PackOverlay::NONE,
        &defaults,
    )
    .unwrap();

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
