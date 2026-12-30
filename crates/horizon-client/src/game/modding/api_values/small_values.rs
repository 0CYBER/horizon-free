//! The recipe JSON text fields, which need a running game; the conversions live in horizon-gameplay.
#[cfg(test)]
mod recipe_tests {
    #[test]
    fn recipe_fluid_ingredient_follows_reloaded_fluid_tags_and_shapes() {
        use horizon_items::items::{Items, TagRegistry};

        mod_platform::__private::part_tests::game_thread();
        let key = |id: &str| mod_api::__private::fluid_key(id).unwrap();
        let stack = |id: &str| mod_api::FluidStack::new(key(id), 1000);

        let mut items = Items::empty();
        items.set_tags(
            TagRegistry::Fluid,
            [
                (
                    "minecraft:water".to_owned(),
                    vec![
                        "minecraft:water".to_owned(),
                        "minecraft:flowing_water".to_owned(),
                    ],
                ),
                (
                    "test:coolant".to_owned(),
                    vec!["minecraft:water".to_owned()],
                ),
                ("test:empty".to_owned(), Vec::new()),
            ]
            .into(),
        );

        let parse = |items: &Items, json: &str| {
            crate::game::native_hooks::parse_recipe_fluid_ingredient(json, &items.fluid_tag_order)
        };

        assert_eq!(
            parse(&items, "not json").unwrap_err(),
            mod_api::RecipeJsonError::InvalidJson
        );
        assert!(parse(&items, r#""absent:fluid""#).unwrap().is_none());
        assert!(parse(&items, r##""#test:missing""##).unwrap().is_none());
        assert!(parse(&items, r##""#test:empty""##).unwrap().is_none());
        assert!(parse(&items, r#"[]"#).unwrap().is_none());
        assert!(
            parse(&items, r#"{"type":"mymod:custom"}"#)
                .unwrap()
                .is_none()
        );

        let bare = parse(&items, r#""water""#).unwrap().unwrap();
        assert_eq!(bare.fluids(), [key("minecraft:water")]);
        assert!(bare.test(&stack("minecraft:water")));
        assert!(!bare.test(&stack("minecraft:lava")));

        let diff = parse(
            &items,
            r##"{"type":"neoforge:difference","base":"#minecraft:water","subtracted":"minecraft:flowing_water"}"##,
        )
        .unwrap()
        .unwrap();
        assert_eq!(diff.fluids(), [key("minecraft:water")]);

        let before = parse(&items, r##""#test:coolant""##).unwrap().unwrap();
        assert_eq!(before.fluids(), [key("minecraft:water")]);

        // Simulate data reload changing published fluid tags.
        items.set_tags(
            TagRegistry::Fluid,
            [(
                "test:coolant".to_owned(),
                vec!["minecraft:lava".to_owned(), "minecraft:water".to_owned()],
            )]
            .into(),
        );
        let after = parse(&items, r##""#test:coolant""##).unwrap().unwrap();
        assert_eq!(
            after.fluids(),
            [key("minecraft:lava"), key("minecraft:water")]
        );
        assert!(after.test(&stack("minecraft:lava")));
    }

    #[test]
    #[ignore = "daily"]
    fn recipe_json_text_fields() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            assert_eq!(
                game.recipe_ingredient("not json").unwrap_err(),
                mod_api::RecipeJsonError::InvalidJson
            );
            assert_eq!(
                game.recipe_result("{").unwrap_err(),
                mod_api::RecipeJsonError::InvalidJson
            );
            assert_eq!(
                game.recipe_result(r#""iron_ingot""#)
                    .unwrap()
                    .unwrap()
                    .item
                    .as_ref(),
                "minecraft:iron_ingot"
            );
            let bare = game.recipe_ingredient(r#""iron_ingot""#).unwrap().unwrap();
            assert_eq!(bare.order, ["minecraft:iron_ingot"]);
            let list = game
                .recipe_ingredient(r#"["iron_ingot", "not_a_real_item", "gold_ingot"]"#)
                .unwrap()
                .unwrap();
            assert_eq!(list.order, ["minecraft:iron_ingot", "minecraft:gold_ingot"]);
            assert!(
                game.recipe_ingredient(r#""not_a_real_item""#)
                    .unwrap()
                    .is_none()
            );
            assert!(
                game.recipe_ingredient(r##""#minecraft:no_such_tag""##)
                    .unwrap()
                    .is_none()
            );
            let tag = game
                .recipe_ingredient(r##""#minecraft:planks""##)
                .unwrap()
                .unwrap();
            assert!(tag.order.iter().any(|id| id == "minecraft:oak_planks"));
            assert!(
                game.recipe_result(r#"{"id":"not_a_real_item"}"#)
                    .unwrap()
                    .is_none()
            );
            let stack = game.recipe_result(r#"{"id":"iron_ingot","count":2,"components":{"minecraft:custom_data":{"answer":42}}}"#).unwrap().unwrap();
            assert_eq!(stack.item.as_ref(), "minecraft:iron_ingot");
            assert_eq!(stack.count, 2);
            // JsonOps converts raw custom data to the narrowest matching NBT type.
            assert_eq!(
                stack
                    .data()
                    .unwrap()
                    .other("minecraft:custom_data")
                    .unwrap()
                    .get("answer"),
                Some(&horizon_core::nbt::Tag::Byte(42))
            );
        });
    }
}
