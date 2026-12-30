use super::*;
#[test]
fn pet_holder_contracts_preserve_siblings_removals_and_prototypes() {
    use serde_json::json;
    let load = load();
    let context = load.loop_context(LoopSide::Server, []);
    for (id, valid, malformed) in [
        (
            "minecraft:cat/sound_variant",
            json!("fixture:valid"),
            vec![
                json!("fixture:missing"),
                json!("#fixture:tag"),
                json!({"id":"fixture:valid"}),
            ],
        ),
        (
            "minecraft:cat/variant",
            json!("fixture:valid"),
            vec![
                json!("fixture:missing"),
                json!("#fixture:tag"),
                json!({"id":"fixture:valid"}),
            ],
        ),
        (
            "minecraft:wolf/sound_variant",
            json!("fixture:valid"),
            vec![
                json!("fixture:missing"),
                json!("#fixture:tag"),
                json!({"id":"fixture:valid"}),
            ],
        ),
        (
            "minecraft:wolf/variant",
            json!("fixture:valid"),
            vec![
                json!("fixture:missing"),
                json!("#fixture:tag"),
                json!({"id":"fixture:valid"}),
            ],
        ),
    ] {
        let mut items = Items::empty();
        let registry = horizon_items::properties::pet_variants::registry(id).unwrap();
        std::sync::Arc::make_mut(&mut items.component_registry)
            .by_registry
            .insert(
                registry.into(),
                horizon_client_core::registries::RegistryIds {
                    ids: vec!["fixture:valid".into(), "fixture:other".into()],
                    tags: vec![],
                },
            );

        std::sync::Arc::make_mut(&mut items.component_registry)
            .persistent_components
            .push("minecraft:custom_data".into());
        assert_invalid_components(id, malformed, &items, &load, &context);
        let (inherited, inherited_absent, raw) =
            assert_component_matching(id, valid, &mut items, &context, []);
        let removal_id = format!("!{id}");
        let mut paper = ItemStack::new("minecraft:paper", 1);
        assert!(inherited.test_in(&context, &paper));
        assert!(!inherited_absent.test_in(&context, &paper));

        paper
            .data_mut()
            .set_other(id, Some(Tag::String("fixture:other".into())));
        assert!(!inherited.test_in(&context, &paper));
        assert!(!inherited_absent.test_in(&context, &paper));
        paper.data_mut().set_other(id, Some(raw));
        assert!(inherited.test_in(&context, &paper));

        paper.data_mut().set_loot_component(id, &None);
        paper
            .data_mut()
            .set_loot_component(&removal_id, &Some(Tag::Compound(Default::default())));
        assert!(!inherited.test_in(&context, &paper));
        assert!(inherited_absent.test_in(&context, &paper));
    }
}
