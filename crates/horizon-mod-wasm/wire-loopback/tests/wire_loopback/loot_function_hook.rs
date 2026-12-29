pub(super) struct LootFunctionHooks;
impl LootFunctionHooks {
    pub(super) fn loot_function(&self, event: &mut mod_api::LootFunctionEvent<'_>) {
        let tag = event
            .tags
            .key(&mod_api::Identifier::parse("test:ingredients").unwrap())
            .unwrap();
        let members = event.tags.items(tag).unwrap();
        assert_eq!(members, vec![event.stack.item]);
        assert_eq!(
            event.tags.lookup_items(tag),
            mod_api::ItemTagLookup::Members(members)
        );
        let key = |name| {
            event
                .tags
                .key(&mod_api::Identifier::parse(name).unwrap())
                .unwrap()
        };
        assert_eq!(
            event.tags.lookup_items(key("test:empty")),
            mod_api::ItemTagLookup::Members(vec![])
        );
        assert_eq!(
            event.tags.lookup_items(key("test:missing")),
            mod_api::ItemTagLookup::Missing
        );
        assert_eq!(event.tags.is_in_tag(event.stack.item, tag), Some(true));
        event.stack.count = 29;
    }
}
