use super::*;
use horizon_core::nbt::Tag;

fn stack(item: &str, count: u32) -> ItemStack {
    ItemStack::new_arc(format!("minecraft:{item}").into(), count)
}

#[test]
fn mod_potions_follow_the_last_vanilla_stack_of_each_item() {
    let stack = |item: &str, potion: &str| ItemStack::new(item, 1).with_potion(potion);
    let mut items = vec![
        stack("minecraft:potion", "minecraft:water"),
        stack("minecraft:potion", "minecraft:luck"),
        ItemStack::new("minecraft:apple", 1),
    ];
    let mods = ["gems:haste".to_owned()];
    assert_eq!(
        add_mod_potions(&mut items, "minecraft:potion", &mods),
        Some(2)
    );
    assert_eq!(items[2].potion(), Some("gems:haste"));
    assert_eq!(items.len(), 4);
    assert_eq!(
        add_mod_potions(&mut items, "minecraft:tipped_arrow", &mods),
        None
    );
    assert_eq!(items.len(), 4);
    // Each category tab gets its own items only.
    let vanilla = [
        stack("minecraft:potion", "minecraft:luck"),
        stack("minecraft:tipped_arrow", "minecraft:luck"),
    ];
    let added = |tab: &str| {
        let mut items = vanilla.to_vec();
        add_mod_potions_to_tab(tab, &mut items, &mods);
        items
            .iter()
            .filter(|s| s.potion() == Some("gems:haste"))
            .map(|s| s.item.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(added("minecraft:food_and_drinks"), ["minecraft:potion"]);
    assert_eq!(added("minecraft:combat"), ["minecraft:tipped_arrow"]);
    assert!(added("minecraft:ingredients").is_empty());
}

#[test]
fn rebuild_deduplicates_nested_variants_in_category_and_search_order() {
    let mut creative = tooltip_tabs();
    let tab_id = "minecraft:building_blocks";
    let mut added = vec![stack("oak_log", 64), stack("air", 1), stack("stone", 0)];
    let variants: Vec<_> = (0..256)
        .map(|variant| {
            let mut inner = stack("stone", 1 + variant % 2);
            inner.data_mut().set_other(
                "minecraft:custom_data",
                Some(Tag::compound([(
                    "marker",
                    Tag::List(vec![Tag::Int((variant / 2) as i32)]),
                )])),
            );
            let mut outer = stack("shulker_box", 1);
            outer.data_mut().container.push((0, inner));
            outer
        })
        .collect();
    added.extend(variants.iter().cloned());
    let mut duplicate = variants[0].clone();
    duplicate.count = 2;
    duplicate.data_mut().bundle_selected.0 = 1;
    added.push(duplicate.clone());
    let mut expected_search = creative.search_items.clone();
    expected_search.extend(variants.iter().cloned());
    let mut expected_category = vec![stack("oak_log", 1)];
    expected_category.extend(variants);
    creative.build(
        false,
        vec![
            (tab_id.to_owned(), added),
            (
                "minecraft:natural_blocks".to_owned(),
                vec![duplicate.clone()],
            ),
        ],
        &Names::default(),
    );
    let category = |id: &str| &creative.tabs.iter().find(|tab| tab.id == id).unwrap().items;
    assert_eq!(category(tab_id), &expected_category);
    assert_eq!(
        category("minecraft:natural_blocks").last(),
        Some(&duplicate)
    );
    assert_eq!(creative.search_items, expected_search);
    assert_eq!(creative.search_index.len(), creative.search_items.len());
}

/// A middle-click on a display item copies `getMaxStackSize`. The component
/// wins over the item's 64; a stack without one still copies the item's size.
#[test]
fn a_display_click_copies_the_stacks_own_max_stack_size() {
    use crate::menu::Input;
    let limit = |s: &ItemStack| creative_stack_limit(s, 64);
    let mut plain = None;
    click_display(&mut plain, Some(&stack("stone", 1)), limit, 0, Input::Clone);
    assert_eq!(plain.unwrap().count, 64);

    let mut shown = stack("stone", 1);
    shown
        .data_mut()
        .set_other("minecraft:max_stack_size", Some(Tag::Int(16)));
    let mut carried = None;
    click_display(&mut carried, Some(&shown), limit, 0, Input::Clone);
    assert_eq!(carried.unwrap().count, 16);
}

/// One click on a display slot showing one stone (max 64; pearls 16).
fn display(
    carried: Option<ItemStack>,
    button: i32,
    input: crate::menu::Input,
) -> (Option<ItemStack>, DisplayClick) {
    let mut carried = carried;
    let max = |s: &ItemStack| if s.item.ends_with("pearl") { 16 } else { 64 };
    let effect = click_display(&mut carried, Some(&stack("stone", 1)), max, button, input);
    (carried, effect)
}

/// Tabs as the export lists them: two block tabs sharing the oak log,
/// ingredients with the top-level book only, the search tab with every
/// stack (a level 1 book only there) and its tags, the inventory.
fn tooltip_tabs() -> Creative {
    let book = |level: u8| {
        format!(
            r#"{{components:{{"minecraft:stored_enchantments":{{"minecraft:sharpness":{level}}}}},count:1,id:"minecraft:enchanted_book"}}"#
        )
    };
    let log = r#"{count:1,id:"minecraft:oak_log"}"#;
    let dirt = r#"{count:1,id:"minecraft:dirt"}"#;
    let tab = |id: &str, kind: &str, items: Vec<String>| serde_json::json!({"id": id, "type": kind, "title": id, "icon": log, "items": items});
    let mut search = tab(
        "minecraft:search",
        "SEARCH",
        vec![log.into(), dirt.into(), book(1), book(5)],
    );
    search["lines"] = serde_json::json!([[], [], [], []]);
    search["tags"] = serde_json::json!([
        [
            "minecraft:logs",
            "minecraft:oak_logs",
            "minecraft:logs_that_burn"
        ],
        ["minecraft:dirt"],
        [],
        []
    ]);
    Creative::from_json(&serde_json::json!({"tabs": [
        tab("minecraft:building_blocks", "CATEGORY", vec![log.into()]),
        tab("minecraft:natural_blocks", "CATEGORY", vec![log.into(), dirt.into()]),
        tab("minecraft:hotbar", "HOTBAR", vec![]),
        search,
        tab("minecraft:ingredients", "CATEGORY", vec![book(5)]),
        tab("minecraft:inventory", "INVENTORY", vec![]),
    ]}))
    .unwrap()
}

#[test]
fn tooltip_lists_the_tabs_that_contain_the_stack() {
    let c = tooltip_tabs();
    let ids = |s: &ItemStack| -> Vec<&str> {
        c.tabs_containing(s)
            .into_iter()
            .map(|i| c.tabs[i].id.as_str())
            .collect()
    };
    // In tab order, the search and inventory tabs left out; the count
    // doesn't matter.
    assert_eq!(
        ids(&stack("oak_log", 37)),
        ["minecraft:building_blocks", "minecraft:natural_blocks"]
    );
    assert_eq!(ids(&stack("dirt", 1)), ["minecraft:natural_blocks"]);
    let mut patched = stack("dirt", 1);
    patched.data_mut();
    assert_eq!(ids(&patched), ["minecraft:natural_blocks"]);
    patched.data_mut().repair_cost = 1;
    assert!(ids(&patched).is_empty());
    // A stack no tab holds: other components, or no creative item.
    let mut damaged = stack("oak_log", 1);
    damaged.damage = 3;
    assert!(ids(&damaged).is_empty());
    assert!(ids(&stack("barrier", 1)).is_empty());
    // A level 1 book is a search-tab-only stack of the ingredients tab.
    let books: Vec<&ItemStack> = c
        .search_items()
        .iter()
        .filter(|s| &*s.item == "minecraft:enchanted_book")
        .collect();
    assert_eq!(ids(books[0]), ["minecraft:ingredients"]);
    assert_eq!(ids(books[1]), ["minecraft:ingredients"]);
}

#[test]
fn tooltip_tab_names_skip_only_a_category_tab_grid() {
    assert!(!tooltip_lists_tabs(true, true));
    // The hotbar row of a category tab, the search tab's grid and hotbar,
    // the inventory tab.
    assert!(tooltip_lists_tabs(true, false));
    assert!(tooltip_lists_tabs(false, true));
    assert!(tooltip_lists_tabs(false, false));
}

#[test]
fn untranslated_mod_items_match_both_the_path_and_the_display_name() {
    let mut c = Creative::from_json(&serde_json::json!({
        "mod_items": [
            ["declared:raw_ruby", "raw_ruby"],
            ["inserted:raw_ruby", "raw_ruby"],
            ["unlisted:raw_ruby", "raw_ruby"]
        ],
        "tabs": [
            {"id":"minecraft:search","type":"SEARCH","items":[]},
            {"id":"gems:stones","type":"CATEGORY","page":1,
             "items":[r#"{id:"declared:raw_ruby",count:1}"#]}
        ]
    }))
    .unwrap();
    let names = Names::default();
    c.build_catalog(
        false,
        None,
        Some(vec![(
            "gems:stones".into(),
            vec![CatalogEdit::Append(ItemStack::new("inserted:raw_ruby", 1))],
        )]),
        &names,
    );
    for term in ["raw ruby", "raw_ruby"] {
        assert_eq!(c.search_results(term, &names), [0, 1, 2], "{term}");
    }
}

struct RemoveRuby(&'static str);
impl crate::pack_hooks::TabModifier for RemoveRuby {
    fn aims_at(&self, tab: &str) -> bool {
        tab == self.0
    }
    fn apply(&self, items: &mut Vec<String>, _: &dyn Fn(&str, &str) -> bool) {
        items.retain(|id| id != "gems:ruby");
    }
    fn icon(&self) -> Option<&str> {
        None
    }
    fn name(&self) -> Option<&serde_json::Value> {
        None
    }
}

#[test]
fn pack_removal_does_not_replace_a_declared_variant_with_a_plain_item() {
    let mut c = Creative::from_json(&serde_json::json!({
        "mod_items":[["gems:ruby","Ruby"],["gems:amber","Amber"]],
        "tabs":[
            {"type":"SEARCH","items":[]},
            {"id":"gems:stones","type":"CATEGORY","page":1,"items":[
                r#"{id:"gems:ruby",count:1,components:{"minecraft:custom_name":{text:"Polished"}}}"#
            ]}
        ]
    }))
    .unwrap();
    c.set_pack_modifiers(vec![Box::new(RemoveRuby("gems:stones"))]);
    assert_eq!(c.search_items(), [ItemStack::new("gems:amber", 1)]);
}

#[test]
fn pack_removal_keeps_only_surviving_hook_variants_and_unlisted_items_in_search() {
    for (id, page) in [("gems:stones", 1), ("minecraft:ingredients", 0)] {
        let mut c = Creative::from_json(&serde_json::json!({
            "mod_items":[["gems:ruby","Ruby"],["gems:opal","Opal"],["gems:amber","Amber"]],
            "tabs":[
                {"type":"SEARCH","items":[]},
                {"id":id,"type":"CATEGORY","page":page,"items":[]}
            ]
        }))
        .unwrap();
        let mut ruby = ItemStack::new("gems:ruby", 1);
        ruby.data_mut().custom_name = Some(Tag::String("Polished".into()));
        let mut opal = ItemStack::new("gems:opal", 1);
        opal.data_mut().custom_name = Some(Tag::String("Faceted".into()));
        c.build(
            false,
            vec![(id.into(), vec![ruby.clone(), opal.clone()])],
            &Names::default(),
        );
        let amber = ItemStack::new("gems:amber", 1);
        assert_eq!(
            c.search_items(),
            [ruby, opal.clone(), amber.clone()],
            "{id}"
        );
        c.set_pack_modifiers(vec![Box::new(RemoveRuby(id))]);
        assert_eq!(c.search_items(), [opal, amber], "{id}");
    }
}

#[test]
fn legacy_category_additions_reach_search() {
    let mut c = Creative::from_legacy(&serde_json::json!([
        {"id":"minecraft:building_blocks","items":["minecraft:stone"]},
        {"id":"minecraft:search","type":"SEARCH"}
    ]))
    .unwrap();
    let names = Names::default();
    c.build(
        false,
        vec![(
            "minecraft:building_blocks".into(),
            vec![stack("oak_log", 1)],
        )],
        &names,
    );
    assert_eq!(c.search_results("oak", &names), [1]);
}

#[test]
fn a_mod_tab_variant_inherits_the_items_search_tags() {
    let c = Creative::from_json(&serde_json::json!({"tabs":[
        {"type":"SEARCH","items":[r#"{id:"minecraft:oak_log",count:1}"#],"tags":[["minecraft:logs"]]},
        {"type":"CATEGORY","page":1,"items":[
            r#"{id:"minecraft:oak_log",count:1,components:{"minecraft:custom_name":{text:"Carved"}}}"#
        ]}
    ]})).unwrap();
    assert_eq!(c.search_results("#logs", &Names::default()), [0, 1]);
}

#[test]
fn search_uses_the_first_remaining_copy_in_edited_mod_tabs() {
    let stone = r#"{id:"minecraft:stone",count:1}"#;
    let mut c = Creative::from_json(&serde_json::json!({"tabs":[
        {"type":"SEARCH","items":[]},
        {"id":"test:a","type":"CATEGORY","page":1,"items":[stone]},
        {"id":"test:b","type":"CATEGORY","page":1,"items":[r#"{id:"minecraft:dirt",count:1}"#,stone]}
    ]})).unwrap();
    c.build_catalog(
        false,
        None,
        Some(vec![(
            "test:a".into(),
            vec![
                CatalogEdit::Remove(stack("stone", 1)),
                CatalogEdit::Append(stack("oak_log", 1)),
            ],
        )]),
        &Names::default(),
    );
    assert_eq!(
        c.search_items(),
        [stack("oak_log", 1), stack("dirt", 1), stack("stone", 1)]
    );
}

#[test]
fn tag_search_lists_the_matching_tags_of_the_stack() {
    let mut c = tooltip_tabs();
    let log = stack("oak_log", 1);
    assert!(c.search_tag_lines(&log).is_empty());
    c.search.set_value("logs");
    assert!(c.search_tag_lines(&log).is_empty());
    c.search.set_value("#logs");
    assert_eq!(
        c.search_tag_lines(&log),
        [
            "#minecraft:logs",
            "#minecraft:oak_logs",
            "#minecraft:logs_that_burn"
        ]
    );
    c.search.set_value("#oak");
    assert_eq!(c.search_tag_lines(&log), ["#minecraft:oak_logs"]);
    c.search.set_value("#mine : burn");
    assert_eq!(c.search_tag_lines(&log), ["#minecraft:logs_that_burn"]);
    assert!(c.search_tag_lines(&stack("dirt", 1)).is_empty());
}

#[test]
fn search_tab_number_keys_swap_over_a_slot_before_typing() {
    let filled = Hover::Display { filled: true };
    let empty = Hover::Display { filled: false };
    // Over an item, the hotbar row or another slot: the hotbar swap.
    assert!(search_key_swaps(true, true, filled, false));
    assert!(search_key_swaps(true, true, Hover::Slot, false));
    // Over an empty display slot, nothing or with a carried stack: text.
    assert!(!search_key_swaps(true, true, empty, false));
    assert!(!search_key_swaps(true, true, Hover::Nothing, false));
    assert!(!search_key_swaps(true, true, filled, true));
    // Letters always type; so do the digits no hotbar key is bound to.
    assert!(!search_key_swaps(false, false, filled, false));
    assert!(!search_key_swaps(true, false, filled, false));
}

#[test]
fn display_slot_clicks_follow_slot_clicked() {
    use crate::menu::Input::*;
    // An empty hand takes the shown stack, or a full one with Shift.
    assert_eq!(display(None, 0, Pickup).0, Some(stack("stone", 1)));
    assert_eq!(display(None, 1, Pickup).0, Some(stack("stone", 1)));
    assert_eq!(display(None, 0, QuickMove).0, Some(stack("stone", 64)));
    // The same item grows by one (left), fills (Shift) or shrinks (right).
    assert_eq!(
        display(Some(stack("stone", 5)), 0, Pickup).0,
        Some(stack("stone", 6))
    );
    assert_eq!(
        display(Some(stack("stone", 64)), 0, Pickup).0,
        Some(stack("stone", 64))
    );
    assert_eq!(
        display(Some(stack("stone", 5)), 0, QuickMove).0,
        Some(stack("stone", 64))
    );
    assert_eq!(
        display(Some(stack("stone", 5)), 1, Pickup).0,
        Some(stack("stone", 4))
    );
    assert_eq!(display(Some(stack("stone", 1)), 1, QuickMove).0, None);
    // Another item is deleted (left) or loses one (right).
    assert_eq!(display(Some(stack("ender_pearl", 9)), 0, Pickup).0, None);
    assert_eq!(display(Some(stack("ender_pearl", 9)), 0, QuickMove).0, None);
    assert_eq!(
        display(Some(stack("ender_pearl", 9)), 1, Pickup).0,
        Some(stack("ender_pearl", 8))
    );
    // Number keys fill a hotbar slot, F fills off-hand, Q drops copies, pick block clones.
    assert_eq!(
        display(None, 3, Swap).1,
        DisplayClick::Hotbar(3, stack("stone", 64))
    );
    assert_eq!(
        display(None, 40, Swap).1,
        DisplayClick::Offhand(stack("stone", 64))
    );
    assert_eq!(
        display(None, 0, Throw).1,
        DisplayClick::Drop(stack("stone", 1))
    );
    assert_eq!(
        display(None, 1, Throw).1,
        DisplayClick::Drop(stack("stone", 64))
    );
    assert_eq!(display(None, 2, Clone).0, Some(stack("stone", 64)));
    assert_eq!(
        display(Some(stack("dirt", 2)), 2, Clone).0,
        Some(stack("dirt", 2))
    );
}

#[test]
fn an_empty_display_slot_deletes_or_shrinks_the_carried_stack() {
    use crate::menu::Input::Pickup;
    let mut carried = Some(stack("dirt", 3));
    click_display(&mut carried, None, |_| 64, 1, Pickup);
    assert_eq!(carried, Some(stack("dirt", 2)));
    click_display(&mut carried, None, |_| 64, 0, Pickup);
    assert_eq!(carried, None);
}

fn creative(items: usize) -> Creative {
    let mut stacks: Vec<String> = ["anvil", "crafting_table", "wooden_hoe"]
        .iter()
        .map(|i| format!("{{count:1,id:\"minecraft:{i}\"}}"))
        .collect();
    stacks.extend((0..items).map(|i| format!("{{count:1,id:\"minecraft:item_{i}\"}}")));
    let mut lines = vec![
        vec!["Anvil"],
        vec!["Crafting Table"],
        vec!["Wooden Hoe", "When in Main Hand:", "-3 Attack Speed"],
    ];
    lines.extend(vec![vec!["Thing"]; items]);
    let mut tags = vec![
        vec!["minecraft:anvil"],
        vec![],
        vec!["minecraft:hoes", "minecraft:enchantable/mining"],
    ];
    tags.extend(vec![vec![]; items]);
    let raw = serde_json::json!({"schema": 2, "tabs": [
        {"id": "minecraft:functional_blocks", "type": "CATEGORY", "row": "TOP", "column": 3, "title": "Functional Blocks",
         "icon": "{count:1,id:\"minecraft:oak_sign\"}", "visible": true,
         "items": ["{count:1,id:\"minecraft:anvil\"}", "{count:1,id:\"minecraft:crafting_table\"}"]},
        {"id": "minecraft:op_blocks", "type": "CATEGORY", "row": "BOTTOM", "column": 5, "title": "Operator Utilities",
         "icon": "{count:1,id:\"minecraft:command_block\"}", "visible": false, "items": []},
        {"id": "minecraft:search", "type": "SEARCH", "row": "TOP", "column": 6, "title": "Search Items",
         "icon": "{count:1,id:\"minecraft:compass\"}", "visible": true,
         "items": stacks, "lines": lines, "tags": tags},
        {"id": "minecraft:inventory", "type": "INVENTORY", "row": "BOTTOM", "column": 6, "title": "Survival Inventory",
         "icon": "{count:1,id:\"minecraft:chest\"}", "visible": true, "items": []}
    ]});
    Creative::from_json(&raw).unwrap()
}

#[test]
fn inventory_tab_slot_layout_matches_vanilla() {
    assert_eq!(Creative::inventory_slots().count(), 41);
    for (slot, expected) in [
        (0, (9.0, 112.0)),
        (8, (153.0, 112.0)),
        (9, (9.0, 54.0)),
        (35, (153.0, 90.0)),
        (560, (54.0, 6.0)),
        (561, (54.0, 33.0)),
        (562, (108.0, 6.0)),
        (563, (108.0, 33.0)),
        (564, (35.0, 20.0)),
    ] {
        assert_eq!(Creative::inventory_slot_position(slot), Some(expected));
    }
    assert_eq!(Creative::inventory_slot_position(100), None);
    assert_eq!(Creative::TRASH_POSITION, (173.0, 112.0));
    let mut c = creative(90);
    c.select(2);
    assert!(c.tab().inventory);
    assert!(!c.can_scroll(&Names::default()));
}

#[test]
fn inventory_tab_can_return_to_category_and_search() {
    let mut c = creative(90);
    for (selected, inventory, search) in [
        (2, true, false),
        (0, false, false),
        (1, false, true),
        (2, true, false),
    ] {
        c.search.set_value("anvil");
        c.scroll = 0.5;
        c.select(selected);
        assert_eq!(c.selected, selected);
        assert_eq!(c.tab().inventory, inventory);
        assert_eq!(c.tab().search, search);
        assert!(c.search.value.is_empty());
        assert_eq!(c.scroll, 0.0);
    }
}

#[test]
fn hidden_tabs_are_skipped() {
    let c = creative(0);
    let ids: Vec<&str> = c.tabs.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "minecraft:functional_blocks",
            "minecraft:search",
            "minecraft:inventory"
        ]
    );
    assert_eq!(c.tabs[0].items[0].item.as_ref(), "minecraft:anvil");
    let mut c = c;
    c.select(1);
    c.search.set_value("anvil");
    c.scroll = 0.5;
    c.select(1);
    assert_eq!((c.search.value.as_str(), c.scroll), ("anvil", 0.0));
    c.select(0);
    assert_eq!(c.search.value, "");
}

#[test]
fn stepping_through_tabs_turns_their_pages() {
    let stack = |id: &str| format!("{{count:1,id:\"minecraft:{id}\"}}");
    let tab = |id: &str, column: u32, page: u32| {
        serde_json::json!({"id": format!("minecraft:{id}"), "type": "CATEGORY", "row": "TOP",
            "column": column, "page": page, "title": id, "icon": stack("stone"),
            "visible": true, "items": [stack("stone")]})
    };
    let raw = serde_json::json!({"schema": 3, "tabs": [
        tab("first", 0, 0), tab("second", 1, 0), tab("modded", 0, 1), tab("more", 1, 2),
        tab("everywhere", 6, 0)
    ]});
    let mut c = Creative::from_json(&raw).unwrap();
    assert_eq!(c.pages(), 3);
    let count = c.tabs.len();
    let mut pages = Vec::new();
    for step in 1..=count {
        let tab = (c.selected + 1) % count;
        c.select(tab);
        assert_eq!(c.selected, tab, "step {step}");
        assert!(
            c.on_page(&c.tabs[tab]),
            "tab {tab} selected on another page"
        );
        pages.push(c.page);
    }
    // A tab every page shows keeps the page it was reached from; then it wraps.
    assert_eq!(pages, [0, 1, 2, 2, 0]);
    // Backwards off the first tab, across pages, the same way.
    c.select((c.selected + count - 1) % count);
    assert_eq!(c.page, 0);
    c.select((c.selected + count - 1) % count);
    assert_eq!(c.page, 2);
}

/// An export built with permissions: the operator tab's stacks, and their
/// place at the end of the search tab, only with them.
fn with_operator_tab() -> Creative {
    let stack = |id: &str| format!("{{count:1,id:\"minecraft:{id}\"}}");
    let raw = serde_json::json!({"schema": 3, "tabs": [
        {"id": "minecraft:building_blocks", "type": "CATEGORY", "row": "TOP", "column": 0, "title": "Building Blocks",
         "icon": stack("bricks"), "visible": true, "items": [stack("stone")]},
        {"id": "minecraft:op_blocks", "type": "CATEGORY", "row": "BOTTOM", "column": 5, "title": "Operator Utilities",
         "icon": stack("command_block"), "visible": false,
         "items": [stack("command_block"), stack("barrier")], "permissions_only": [0, 1]},
        {"id": "minecraft:search", "type": "SEARCH", "row": "TOP", "column": 6, "title": "Search Items",
         "icon": stack("compass"), "visible": true,
         "items": [stack("stone"), stack("command_block"), stack("barrier")],
         "lines": [["Stone"], ["Command Block"], ["Barrier"]], "tags": [[], [], []],
         "permissions_only": [1, 2]},
        {"id": "minecraft:inventory", "type": "INVENTORY", "row": "BOTTOM", "column": 6, "title": "Survival Inventory",
         "icon": stack("chest"), "visible": true, "items": []}
    ]});
    Creative::from_json(&raw).unwrap()
}

fn tab_ids(c: &Creative) -> Vec<&str> {
    c.tabs.iter().map(|t| t.id.as_str()).collect()
}

/// The game's `refresh_creative_tabs`, with `mods` answering each tab
/// (`BuildCreativeModeTabContentsEvent`): true when the tabs were built.
fn refresh_with(
    c: &mut Creative,
    permissions: bool,
    names: &Names,
    mods: &dyn Fn(&str, bool) -> Vec<ItemStack>,
) -> bool {
    let Some(tabs) = c.tabs_to_build(permissions) else {
        return false;
    };
    let added = tabs
        .into_iter()
        .map(|tab| {
            let items = mods(&tab, permissions);
            (tab, items)
        })
        .collect();
    c.build(permissions, added, names);
    true
}

fn refresh(c: &mut Creative, permissions: bool, names: &Names) -> bool {
    refresh_with(c, permissions, names, &|_, _| Vec::new())
}

fn ids(items: &[ItemStack]) -> Vec<&str> {
    items.iter().map(|s| s.item.as_ref()).collect()
}

#[test]
fn operator_stacks_stay_out_without_permissions() {
    let c = with_operator_tab();
    let names = Names::default();
    assert_eq!(
        tab_ids(&c),
        [
            "minecraft:building_blocks",
            "minecraft:search",
            "minecraft:inventory"
        ]
    );
    assert_eq!(c.search_items().len(), 1);
    assert!(c.search_results("command", &names).is_empty());
    assert_eq!(c.search_results("", &names), [0]);
}

#[test]
fn operator_tab_comes_and_goes_with_permissions() {
    let mut c = with_operator_tab();
    let names = Names::default();
    // The first build after loading, then only when permissions change.
    assert!(refresh(&mut c, false, &names));
    assert!(!refresh(&mut c, false, &names));
    assert!(refresh(&mut c, true, &names));
    assert!(!refresh(&mut c, true, &names));
    assert_eq!(
        tab_ids(&c),
        [
            "minecraft:building_blocks",
            "minecraft:op_blocks",
            "minecraft:search",
            "minecraft:inventory"
        ]
    );
    let op: Vec<&str> = c.tabs[1].items.iter().map(|s| s.item.as_ref()).collect();
    assert_eq!(op, ["minecraft:command_block", "minecraft:barrier"]);
    assert_eq!(c.search_results("command", &names), [1]);
    assert_eq!(c.search_results("", &names), [0, 1, 2]);
    // The search tab keeps its place across the rebuild.
    c.select(2);
    c.search.set_value("block");
    assert!(refresh(&mut c, false, &names));
    assert!(c.tab().search);
    assert_eq!(c.search.value, "block");
    assert!(c.items(&names).is_empty());
    // The selected operator tab is left empty: the default tab instead.
    refresh(&mut c, true, &names);
    c.select(1);
    assert_eq!(c.items(&names).len(), 2);
    refresh(&mut c, false, &names);
    assert_eq!(c.tab().id, "minecraft:building_blocks");
    assert_eq!(c.items(&names)[0].item.as_ref(), "minecraft:stone");
}

#[test]
fn mods_are_asked_for_each_item_tab_only() {
    let mut c = with_operator_tab();
    let names = Names::default();
    let asked = std::cell::RefCell::new(Vec::new());
    refresh_with(&mut c, false, &names, &|tab, permissions| {
        asked.borrow_mut().push((tab.to_owned(), permissions));
        Vec::new()
    });
    // Not the search or survival inventory tabs; the operator tab even
    // without permissions, as vanilla builds it (and leaves it empty).
    assert_eq!(
        *asked.borrow(),
        [
            ("minecraft:building_blocks".to_owned(), false),
            ("minecraft:op_blocks".to_owned(), false)
        ]
    );
}

#[test]
fn mods_stacks_follow_the_tabs_own_and_join_the_search_tab() {
    let mut c = with_operator_tab();
    let names = Names::default();
    let mods = |tab: &str, _: bool| match tab {
        "minecraft:building_blocks" => vec![
            ItemStack::new("ae2:sky_stone_block", 1),
            // Already in the tab and the search tab: not listed twice.
            ItemStack::new("minecraft:stone", 1),
            // Empty stacks are left out.
            ItemStack::new("ae2:quartz_block", 0),
            ItemStack::new("minecraft:air", 1),
            // Listed once, though accepted twice.
            ItemStack::new("ae2:sky_stone_block", 1),
        ],
        _ => Vec::new(),
    };
    assert!(refresh_with(&mut c, false, &names, &mods));
    assert_eq!(
        ids(&c.tabs[0].items),
        ["minecraft:stone", "ae2:sky_stone_block"]
    );
    assert_eq!(
        ids(c.search_items()),
        ["minecraft:stone", "ae2:sky_stone_block"]
    );
    // Searched by its name, which it has no exported line for.
    assert_eq!(c.search_results("sky", &names), [1]);
    assert_eq!(c.search_results("ae2:", &names), [1]);
    c.select(0);
    assert_eq!(
        ids(&c.items(&names)),
        ["minecraft:stone", "ae2:sky_stone_block"]
    );
}

#[test]
fn resource_reload_recollects_with_unchanged_permissions() {
    let mut c = with_operator_tab();
    let names = Names::default();
    refresh_with(&mut c, false, &names, &|_, _| {
        vec![ItemStack::new("example:old", 1)]
    });
    assert!(c.tabs_to_build(false).is_none());
    c.invalidate_build();
    refresh_with(&mut c, false, &names, &|_, _| {
        vec![ItemStack::new("example:new", 1)]
    });
    assert_eq!(ids(c.search_items()), ["minecraft:stone", "example:new"]);
    assert!(c.tabs_to_build(false).is_none());
}

#[test]
fn a_rebuild_asks_the_mods_again() {
    let mut c = with_operator_tab();
    let names = Names::default();
    // An operator-only stack a mod lists with permissions alone.
    let mods = |tab: &str, permissions: bool| {
        if tab == "minecraft:op_blocks" && permissions {
            vec![ItemStack::new("ae2:debug_card", 1)]
        } else {
            Vec::new()
        }
    };
    refresh_with(&mut c, false, &names, &mods);
    assert_eq!(
        tab_ids(&c),
        [
            "minecraft:building_blocks",
            "minecraft:search",
            "minecraft:inventory"
        ]
    );
    refresh_with(&mut c, true, &names, &mods);
    assert_eq!(
        ids(&c.tabs[1].items),
        [
            "minecraft:command_block",
            "minecraft:barrier",
            "ae2:debug_card"
        ]
    );
    assert_eq!(
        ids(c.search_items()),
        [
            "minecraft:stone",
            "minecraft:command_block",
            "minecraft:barrier",
            "ae2:debug_card"
        ]
    );
    // Without permissions the mod's stack goes with the tab.
    refresh_with(&mut c, false, &names, &mods);
    assert_eq!(ids(c.search_items()), ["minecraft:stone"]);
}

#[test]
fn a_mods_stack_brings_back_an_empty_category_tab() {
    let mut c = with_operator_tab();
    let names = Names::default();
    // `shouldDisplay`: a category tab with a stack is shown, whoever added it.
    refresh_with(&mut c, false, &names, &|tab, _| {
        if tab == "minecraft:op_blocks" {
            vec![ItemStack::new("ae2:creative_energy_cell", 1)]
        } else {
            Vec::new()
        }
    });
    assert_eq!(tab_ids(&c)[1], "minecraft:op_blocks");
    assert_eq!(ids(&c.tabs[1].items), ["ae2:creative_energy_cell"]);
}

mod search_and_holders;
