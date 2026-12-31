use super::*;

fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    super::bell_command_identity_tests::with_game(test);
}

fn held(tag: &Tag, key: &str) -> Option<(String, i64)> {
    let items = tag.get(key)?;
    let Tag::List(list) = items else { return None };
    let first = list.first()?;
    let id = save::text(first.get("id"))?;
    let count = save::number(first.get("count"))?;
    Some((id, count))
}

fn container_held(tag: &Tag) -> Option<(String, i64)> {
    let entries = tag.get("components")?.get("minecraft:container")?;
    let Tag::List(list) = entries else {
        return None;
    };
    let first = list.first()?;
    let id = save::text(first.get("item")?.get("id"))?;
    let count = save::number(first.get("item")?.get("count"))?;
    Some((id, count))
}

/// `/setblock` with a shelf's `Items` and the same stack as a
/// `minecraft:container` component: vanilla's `loadWithComponents`
/// keeps both (the items in `Items`, the component beside them), and a
/// components-only tag keeps its `align_items_to_bottom` flip.
#[test]
#[ignore = "daily"]
fn setblock_shelf_keeps_items_container_component_and_alignment() {
    with_game(|game| {
        assert!(game.run_command(
            r#"setblock 4 200 4 oak_shelf{Items:[{Slot:0b,id:"minecraft:stone",count:3}],components:{"minecraft:container":[{slot:0,item:{id:"minecraft:stone",count:3}}]}}"#
        ));
        let tag = game
            .block_entity_nbt([4, 200, 4])
            .expect("placed shelf entity");
        assert_eq!(tag.get("id"), Some(&Tag::String("minecraft:shelf".into())));
        assert_eq!(
            held(&tag, "Items"),
            Some(("minecraft:stone".to_owned(), 3)),
            "shelf Items kept: {tag:?}"
        );
        assert_eq!(
            container_held(&tag),
            Some(("minecraft:stone".to_owned(), 3)),
            "shelf container component kept: {tag:?}"
        );

        assert!(game.run_command(
            r#"setblock 6 200 4 oak_shelf{align_items_to_bottom:1b,components:{"minecraft:container":[{slot:0,item:{id:"minecraft:stone",count:3}}]}}"#
        ));
        let tag = game
            .block_entity_nbt([6, 200, 4])
            .expect("aligned shelf entity");
        assert_eq!(
            tag.get("align_items_to_bottom"),
            Some(&Tag::Byte(1)),
            "alignment kept: {tag:?}"
        );
        assert_eq!(
            container_held(&tag),
            Some(("minecraft:stone".to_owned(), 3)),
            "container component kept: {tag:?}"
        );

        // The same `Items` retention for a chest and a barrel.
        assert!(game.run_command(
            r#"setblock 8 200 4 chest{Items:[{Slot:9b,id:"minecraft:apple",count:1}]}"#
        ));
        let tag = game
            .block_entity_nbt([8, 200, 4])
            .expect("placed chest entity");
        let items = tag.get("Items").expect("chest Items");
        let Tag::List(list) = items else {
            panic!("chest Items not a list: {tag:?}");
        };
        assert_eq!(list.len(), 1, "chest Items kept: {tag:?}");
        assert_eq!(list[0].get("Slot"), Some(&Tag::Byte(9)));
        assert_eq!(
            save::text(list[0].get("id")).as_deref(),
            Some("minecraft:apple")
        );

        assert!(game.run_command(
            r#"setblock 10 200 4 barrel{Items:[{Slot:0b,id:"minecraft:apple",count:1}]}"#
        ));
        let tag = game
            .block_entity_nbt([10, 200, 4])
            .expect("placed barrel entity");
        assert_eq!(
            held(&tag, "Items"),
            Some(("minecraft:apple".to_owned(), 1)),
            "barrel Items kept: {tag:?}"
        );
    });
}
