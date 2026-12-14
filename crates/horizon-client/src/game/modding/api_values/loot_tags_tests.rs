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
