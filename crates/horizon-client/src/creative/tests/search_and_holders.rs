use super::*;

#[test]
fn saved_hotbars_tab_shows_its_rows_and_locks_the_hint() {
    let mut c = Creative::from_json(&serde_json::json!({"schema": 2, "tabs": [
        {"id": "minecraft:hotbar", "type": "HOTBAR", "row": "TOP", "column": 5, "title": "Saved Hotbars",
         "icon": "{count:1,id:\"minecraft:bookshelf\"}", "visible": true, "items": []},
        {"id": "minecraft:inventory", "type": "INVENTORY", "row": "BOTTOM", "column": 6, "title": "Survival Inventory",
         "icon": "{count:1,id:\"minecraft:chest\"}", "visible": true, "items": []}
    ]}))
    .unwrap();
    assert!(c.tab().hotbar);
    assert!(!c.tab_headers()[1].hotbar);
    let mut hint = stack("paper", 1);
    hint.data_mut().set_other(
        "minecraft:creative_slot_lock",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    // A saved sword in slot 0, an empty slot, then the hint.
    c.set_saved_hotbars(vec![stack("diamond_sword", 1), stack("air", 0), hint]);
    let names = Names::default();
    let window = c.display_window(&names);
    assert_eq!(
        window.stack(Creative::DISPLAY).cloned(),
        Some(stack("diamond_sword", 1))
    );
    assert_eq!(window.stack(Creative::DISPLAY + 1), None);
    assert_eq!(window.stack(Creative::DISPLAY + 3), None);
    let hint = window.stack(Creative::DISPLAY + 2).unwrap().clone();
    assert!(slot_locked(&hint));
    assert!(!slot_locked(&stack("diamond_sword", 1)));
    // CustomCreativeSlot.mayPickup: the hint is never taken, and a carried
    // stack stays as it is.
    use crate::menu::Input::*;
    for (carried, button, input) in [
        (None, 0, Pickup),
        (None, 0, QuickMove),
        (None, 2, Clone),
        (None, 3, Swap),
        (None, 0, Throw),
        (Some(stack("dirt", 2)), 0, Pickup),
        (Some(stack("dirt", 2)), 1, Pickup),
    ] {
        let mut carried = carried;
        let before = carried.clone();
        let effect = click_display(&mut carried, Some(&hint), |_| 64, button, input);
        assert_eq!(effect, DisplayClick::Nothing);
        assert_eq!(carried, before);
    }
}

/// `CreativeModeInventoryScreen.keyPressed`: from a tab that is not the
/// search, the chat key selects `CreativeModeTabs.searchTab`, which focuses
/// the search box and empties the query the other tab left.
#[test]
fn the_chat_key_opens_the_search_tab() {
    let mut c = creative(0);
    c.search.set_value("anvil");
    let tab = c.search_tab().expect("the fixture has a search tab");
    assert!(c.tabs[tab].search);
    assert!(!c.tab().search);
    c.select(tab);
    assert!(c.tab().search);
    assert!(c.search.focused);
    assert_eq!(c.search.value, "", "another tab empties the query");
}

#[test]
fn search_matches_vanilla_trees() {
    let c = creative(0);
    let names = Names::default();
    let q = |s: &str| c.search_results(s, &names);
    assert_eq!(q(""), [0, 1, 2]);
    assert_eq!(q("ANVIL"), [0]);
    assert_eq!(q("table"), [1]);
    assert_eq!(q("a"), [0, 1, 2]);
    // Tooltip lines, not just names; no trimming without a colon.
    assert_eq!(q("attack speed"), [2]);
    assert_eq!(q(" anvil"), Vec::<usize>::new());
    // A colon searches the id: namespace, then the path or a tooltip line.
    assert_eq!(q("minecraft:crafting_t"), [1]);
    assert_eq!(q(" minecraft : hoe "), [2]);
    assert_eq!(q("mine:anvil"), [0]);
    assert_eq!(q("other:anvil"), Vec::<usize>::new());
    assert_eq!(q(":"), [0, 1, 2]);
    // Tags after "#": only stacks with tags.
    assert_eq!(q("#"), [0, 2]);
    assert_eq!(q("#hoe"), [2]);
    assert_eq!(q("#minecraft:enchantable/"), [2]);
    assert_eq!(q("#craft"), Vec::<usize>::new());
}

#[test]
fn search_matches_the_display_name_in_the_selected_language() {
    let c = creative(0);
    let names = Names {
        lang: Some(Arc::new(lang::Language::of(
            "en_us",
            [
                ("item.minecraft.anvil".to_owned(), "铁砧".to_owned()),
                ("item.minecraft.wooden_hoe".to_owned(), "木锄".to_owned()),
            ],
        ))),
        ..Default::default()
    };
    let tr = |k: &str| names.get(k).map(str::to_owned);
    let local = c.localized_lines(&tr, false);
    let q = |s: &str| c.search_results_in(s, &names, &local, false, false);
    assert_eq!(q("铁砧"), [0]);
    assert_eq!(q("木锄"), [2]);
    // Only the selected language's lines count outside English.
    assert!(q("anvil").is_empty());
    assert_eq!(
        c.search_results_in("anvil", &names, &local, true, false),
        [0]
    );
    // A colon's path searches the display name too.
    assert_eq!(q("minecraft:铁砧"), [0]);
}

#[test]
fn a_stew_without_an_exported_anchor_is_searchable_by_localized_effect() {
    let mut c = creative(0);
    c.set_stew_holders(
        horizon_items::flowers::SuspiciousStewHolders::vanilla(),
        vec!["minecraft:poppy".into()],
    );
    let local = c.localized_lines(
        &|key| (key == "effect.minecraft.night_vision").then(|| "Vision nocturne".into()),
        false,
    );
    let results = c.search_results_in("nocturne", &Names::default(), &local, false, false);
    assert_eq!(results, [c.search_items().len() - 1]);
}

#[test]
fn search_matches_every_localized_tooltip_line() {
    // Vanilla's FullTextSearchTree indexes the selected language's
    // tooltip lines; the export's English lines do not apply.
    let c = creative(0);
    let names = Names::default();
    let ru: HashMap<&str, &str> = HashMap::from([("item.minecraft.anvil", "Наковальня")]);
    let tr = |k: &str| ru.get(k).map(|v| (*v).to_owned());
    let local = c.localized_lines(&tr, false);
    let q = |s: &str, english| c.search_results_in(s, &names, &local, english, false);
    assert_eq!(q("наков", false), [0]);
    assert!(q("anvil", false).is_empty());
    assert_eq!(q("anvil", true), [0]);
}

#[test]
fn search_uses_the_games_tooltip_lines_when_provided() {
    // The game hands over its normal creative tooltip lines (mod edits
    // included): they replace the exported lines outright, while ids
    // and tags still search as before.
    let mut c = creative(0);
    let names = Names::default();
    assert!(c.search_tooltip_lines_stale());
    c.set_search_tooltip_lines(vec![
        vec!["replacement words".to_owned()],
        vec!["Crafting Table".to_owned()],
        vec!["Wooden Hoe".to_owned()],
    ]);
    assert!(!c.search_tooltip_lines_stale());
    let q = |s: &str| c.search_results(s, &names);
    assert_eq!(q("replacement"), [0]);
    // Stale exported text - the old name and the hoe's lines - is gone.
    assert!(q("anvil").is_empty());
    assert!(q("attack speed").is_empty());
    assert_eq!(q("table"), [1]);
    // Id and tag searches are unaffected.
    assert_eq!(q("minecraft:anvil"), [0]);
    assert_eq!(q("#hoe"), [2]);
}

#[test]
fn scrollbar_drag_follows_the_mouse_while_held() {
    let mut c = creative(90);
    let names = Names::default();
    c.selected = 1;
    // Pressing the track holds the scrollbar without moving it.
    assert!(c.press_scrollbar(180.0, 60.0, &names));
    assert!(c.scrolling);
    assert_eq!(c.scroll, 0.0);
    // Dragging maps the cursor height onto the track (minus half the thumb).
    assert!(c.drag_scrollbar(18.0 + 7.5 + 48.5));
    assert!((c.scroll - 0.5).abs() < 1e-6);
    // The cursor may leave the track, the panel or the window: it keeps scrolling.
    c.drag_scrollbar(400.0);
    assert_eq!(c.scroll, 1.0);
    c.drag_scrollbar(-50.0);
    assert_eq!(c.scroll, 0.0);
    c.drag_scrollbar(18.0 + 7.5 + 97.0 * 0.25);
    assert!((c.scroll - 0.25).abs() < 1e-6);
    let rows = (93usize.div_ceil(9) - 5) as f32;
    assert_eq!(c.first_row(&names), (0.25 * rows + 0.5) as usize);
    // Releasing stops it.
    c.release();
    assert!(!c.drag_scrollbar(400.0));
    assert!((c.scroll - 0.25).abs() < 1e-6);
    // Off the track, or with too few items, it isn't held.
    assert!(!c.press_scrollbar(170.0, 60.0, &names));
    assert!(!c.press_scrollbar(180.0, 130.0, &names));
    c.selected = 0;
    assert!(c.press_scrollbar(180.0, 60.0, &names));
    assert!(!c.scrolling);
}

#[test]
fn scrollbar_asks_for_the_cursor_its_state_calls_for() {
    use crate::widgets::Cursor;
    let names = Names::default();
    let mut c = creative(90);
    c.selected = 1;
    // Over the track: the hand. Beside it: no request at all.
    assert_eq!(
        c.scrollbar_cursor((180.0, 60.0), &names),
        Some(Cursor::PointingHand)
    );
    assert_eq!(c.scrollbar_cursor((170.0, 60.0), &names), None);
    // Held: the vertical resize, until it is released.
    assert!(c.press_scrollbar(180.0, 60.0, &names));
    assert_eq!(
        c.scrollbar_cursor((180.0, 60.0), &names),
        Some(Cursor::ResizeNs)
    );
    c.release();
    assert_eq!(
        c.scrollbar_cursor((180.0, 60.0), &names),
        Some(Cursor::PointingHand)
    );
    // The inventory tab has nothing to scroll, so the bar is not allowed.
    c.selected = 0;
    assert_eq!(
        c.scrollbar_cursor((180.0, 60.0), &names),
        Some(Cursor::NotAllowed)
    );
}

/// `CreativeModeInventoryScreen.selectTab`: the search box is focused on
/// its own tab and loses the focus when another tab is shown (and, hidden,
/// is no longer the field a key types into).
#[test]
fn the_search_box_loses_the_focus_with_its_tab() {
    let mut c = creative(0);
    let search = c
        .tabs
        .iter()
        .position(|t| t.search)
        .expect("the fixture has a search tab");
    c.select(search);
    assert!(c.search.focused);
    c.select(0);
    assert!(!c.search.focused, "another tab takes the focus away");
    assert!(!c.tab().search);
    c.select(search);
    assert!(c.search.focused, "and the search tab takes it back");
}

#[test]
fn creative_tab_titles_have_vanilla_keys() {
    assert_eq!(
        item_group_key("minecraft:building_blocks"),
        Some("itemGroup.buildingBlocks")
    );
    assert_eq!(
        item_group_key("minecraft:food_and_drinks"),
        Some("itemGroup.foodAndDrink")
    );
    assert_eq!(item_group_key("minecraft:hotbar"), Some("itemGroup.hotbar"));
    assert_eq!(item_group_key("minecraft:nonsense"), None);
}

#[test]
fn wheel_moves_one_row_per_notch() {
    let mut c = creative(90);
    let names = Names::default();
    c.selected = 1;
    let rows = (93usize.div_ceil(9) - 5) as f32;
    c.wheel(-1.0, &names);
    assert!((c.scroll - 1.0 / rows).abs() < 1e-6);
    assert_eq!(c.first_row(&names), 1);
    c.wheel(5.0, &names);
    assert_eq!(c.scroll, 0.0);
    assert_eq!(c.scroller_offset(), 0.0);
    c.scroll = 1.0;
    assert_eq!(c.scroller_offset(), 95.0);
}

#[test]
fn search_edits_at_its_cursor() {
    use winit::keyboard::KeyCode;
    let mut c = creative(0);
    c.select(1);
    c.search.insert_text("hello world");
    for _ in 0..5 {
        assert!(c.search.key(KeyCode::ArrowLeft, false, false));
    }
    c.search.insert_text("X");
    assert_eq!(c.search.value, "hello Xworld");
    c.search.key(KeyCode::Home, false, true);
    c.search.insert_text("Y");
    assert_eq!(c.search.value, "Yworld");
    // Ctrl+Left jumps a word; one step right and Backspace deletes before the cursor.
    c.search.key(KeyCode::ArrowLeft, true, false);
    c.search.key(KeyCode::ArrowRight, false, false);
    c.search.key(KeyCode::Backspace, false, false);
    assert_eq!(c.search.value, "world");
}

#[test]
fn unselected_tabs_want_the_hand_strictly_inside() {
    let tab = |top, column| Tab {
        id: String::new(),
        title: String::new(),
        icon: ItemStack::new("minecraft:stone", 1),
        items: Vec::new(),
        top,
        column,
        search: false,
        inventory: false,
        hotbar: false,
        page: 0,
        name: None,
    };
    // Top row, second column: the button spans x 27..53, y -28..4.
    let t = tab(true, 1);
    assert!(Creative::tab_wants_hand(&t, false, (40.0, -10.0)));
    assert!(!Creative::tab_wants_hand(&t, true, (40.0, -10.0)));
    // Its edges ask for nothing; the mouse counts in whole pixels.
    assert!(!Creative::tab_wants_hand(&t, false, (27.0, -10.0)));
    assert!(!Creative::tab_wants_hand(&t, false, (27.9, -10.0)));
    assert!(Creative::tab_wants_hand(&t, false, (28.0, -10.0)));
    assert!(Creative::tab_wants_hand(&t, false, (52.9, -10.0)));
    assert!(!Creative::tab_wants_hand(&t, false, (53.0, -10.0)));
    assert!(!Creative::tab_wants_hand(&t, false, (40.0, -28.0)));
    assert!(Creative::tab_wants_hand(&t, false, (40.0, -27.0)));
    assert!(Creative::tab_wants_hand(&t, false, (40.0, 3.9)));
    assert!(!Creative::tab_wants_hand(&t, false, (40.0, 4.0)));
    // Bottom row, right-aligned inventory column: x 169..195, y 132..164.
    let b = tab(false, 6);
    assert!(Creative::tab_wants_hand(&b, false, (180.0, 140.0)));
    assert!(!Creative::tab_wants_hand(&b, false, (169.0, 140.0)));
    assert!(Creative::tab_wants_hand(&b, false, (170.0, 140.0)));
    assert!(!Creative::tab_wants_hand(&b, false, (180.0, 132.0)));
}

/// An empty export (`{"tabs":[]}`) leaves no tabs. `tab()` and
/// `items()` used `tabs.len() - 1`, which underflows and panics;
/// both now handle the empty case.
#[test]
fn empty_creative_tabs_do_not_panic_on_tab_or_items() {
    let c = Creative::from_json(&serde_json::json!({"tabs": []})).unwrap();
    assert!(c.tabs.is_empty());
    // Fallback tab: no panic, empty id, not search.
    assert_eq!(c.tab().id, "");
    assert!(!c.tab().search);
    let names = Names::default();
    assert!(c.items(&names).is_empty());
    assert!(c.tab_headers().is_empty());
    assert_eq!(c.search_tab(), None);
}

/// `CreativeModeInventoryScreen.checkTabHovering`: the 3-pixel inset of a
/// tab's 26x32 slot (21x27) is the hover area whose name the screen shows.
#[test]
fn only_a_tabs_inset_icon_is_hovered() {
    let screen = tooltip_tabs();
    let tab = &screen.tabs[0];
    let (x, y) = Creative::tab_position(tab);
    let at =
        |dx: f32, dy: f32| Creative::hovered_tab(&screen.tabs, 0, (0.0, 0.0), (x + dx, y + dy));
    assert_eq!(at(4.0, 4.0), Some(0));
    assert_eq!(at(23.5, 4.0), Some(0));
    assert_eq!(at(2.0, 4.0), None);
    assert_eq!(at(24.0, 4.0), None);
    assert_eq!(at(4.0, 2.0), None);
    assert_eq!(at(4.0, 30.0), None);
}

/// Off-page tabs sit in the same slot as the tab drawn there, so hover
/// must ignore them and name the tab on the page shown.
#[test]
fn hovered_tab_follows_the_page_shown() {
    let stack = |id: &str| format!("{{count:1,id:\"minecraft:{id}\"}}");
    let tab = |id: &str, column: u32, page: u32| {
        serde_json::json!({"id": format!("minecraft:{id}"), "type": "CATEGORY", "row": "TOP",
            "column": column, "page": page, "title": id, "icon": stack("stone"),
            "visible": true, "items": [stack("stone")]})
    };
    let screen = Creative::from_json(&serde_json::json!({"schema": 3, "tabs": [
        tab("building_blocks", 0, 0),
        tab("modded", 0, 1),
        tab("search", 6, 0),
    ]}))
    .unwrap();
    let at = |page: u32, tab: usize| {
        let (x, y) = Creative::tab_position(&screen.tabs[tab]);
        Creative::hovered_tab(&screen.tabs, page, (0.0, 0.0), (x + 4.0, y + 4.0))
    };
    // Page 0: the vanilla tab in column 0, not the mod tab that shares it.
    assert_eq!(at(0, 0), Some(0));
    // Page 1: the same slot is the mod tab; the vanilla tab is not hovered.
    assert_eq!(at(1, 0), Some(1));
    assert_eq!(at(1, 1), Some(1));
    // A right-hand tab (column >= 5) still hovers on every page.
    assert_eq!(at(0, 2), Some(2));
    assert_eq!(at(1, 2), Some(2));
}

#[test]
fn live_painting_holders_rebuild_functional_op_and_search_tabs() {
    let export = serde_json::json!({"schema": 3, "tabs": [
        {
            "id": "minecraft:functional_blocks", "type": "CATEGORY", "row": "TOP",
            "column": 0, "title": "Functional Blocks", "icon": "{count:1,id:\"minecraft:oak_sign\"}",
            "items": [
                "{count:1,id:\"minecraft:painting\"}",
                "{components:{\"minecraft:painting/variant\":\"minecraft:alban\"},count:1,id:\"minecraft:painting\"}",
                "{count:1,id:\"minecraft:bookshelf\"}"
            ]
        },
        {
            "id": "minecraft:op_blocks", "type": "CATEGORY", "row": "BOTTOM",
            "column": 5, "title": "Operator Utilities", "icon": "{count:1,id:\"minecraft:command_block\"}",
            "permissions_only": [0, 1],
            "items": [
                "{count:1,id:\"minecraft:command_block\"}",
                "{components:{\"minecraft:painting/variant\":\"minecraft:earth\"},count:1,id:\"minecraft:painting\"}"
            ]
        },
        {
            "id": "minecraft:search", "type": "SEARCH", "row": "TOP",
            "column": 5, "title": "Search", "icon": "{count:1,id:\"minecraft:compass\"}",
            "permissions_only": [3, 4],
            "items": [
                "{count:1,id:\"minecraft:painting\"}",
                "{components:{\"minecraft:painting/variant\":\"minecraft:alban\"},count:1,id:\"minecraft:painting\"}",
                "{count:1,id:\"minecraft:bookshelf\"}",
                "{count:1,id:\"minecraft:command_block\"}",
                "{components:{\"minecraft:painting/variant\":\"minecraft:earth\"},count:1,id:\"minecraft:painting\"}"
            ],
            "lines": [
                ["Painting"],
                ["Painting", "Albanian", "Kristoffer Zetterstrand", "1x1"],
                ["Bookshelf"],
                ["Command Block"],
                ["Painting", "Earth", "2x2"]
            ],
            "tags": [[], [], [], [], []]
        }
    ]});
    let mut c = Creative::from_json(&export).unwrap();
    c.set_painting_holders(Some(vec![
        PaintingHolder {
            id: "test:wide".into(),
            width: 2,
            height: 1,
            placeable: true,
            title: Some(serde_json::json!({"text": "Grand Mural"})),
            author: Some(serde_json::json!({"text": "Pack Artist"})),
        },
        PaintingHolder {
            id: "minecraft:earth".into(),
            width: 2,
            height: 2,
            placeable: true,
            title: Some(serde_json::json!({"text": "Earth"})),
            author: None,
        },
        PaintingHolder {
            id: "test:tall".into(),
            width: 1,
            height: 2,
            placeable: true,
            title: Some(serde_json::json!({"text": "Tall Banner"})),
            author: None,
        },
        PaintingHolder {
            id: "test:secret".into(),
            width: 1,
            height: 1,
            placeable: false,
            title: Some(serde_json::json!({"text": "Hidden Art"})),
            author: None,
        },
    ]));

    // Without operator permissions: Functional Blocks lists placeable paintings
    // sorted by (area, width) after plain painting, and Search excludes non-placeable.
    let func = c
        .tabs
        .iter()
        .find(|t| t.id == "minecraft:functional_blocks")
        .unwrap();
    let func_variants: Vec<Option<String>> =
        func.items.iter().map(preset_painting_variant).collect();
    assert_eq!(
        func_variants,
        vec![
            None,
            Some("test:tall".into()),
            Some("test:wide".into()),
            Some("minecraft:earth".into()),
            None,
        ]
    );
    assert!(
        !c.tabs.iter().any(|t| t.id == "minecraft:op_blocks"),
        "op_blocks stays hidden without permissions"
    );
    assert!(
        !c.operator_only(&preset_painting_stack("minecraft:earth")),
        "a painting made placeable by live holders is no longer operator-only"
    );
    assert!(
        c.operator_only(&preset_painting_stack("test:secret")),
        "a live non-placeable painting is operator-only"
    );

    let names = Names::default();
    assert_eq!(
        c.search_results("Grand Mural", &names)
            .into_iter()
            .map(|i| preset_painting_variant(&c.search_items()[i]))
            .collect::<Vec<_>>(),
        vec![Some("test:wide".into())]
    );
    assert_eq!(
        c.search_results("Pack Artist", &names)
            .into_iter()
            .map(|i| preset_painting_variant(&c.search_items()[i]))
            .collect::<Vec<_>>(),
        vec![Some("test:wide".into())]
    );
    assert!(c.search_results("Hidden Art", &names).is_empty());

    // With operator permissions: op_blocks and Search include the non-placeable painting.
    c.build(true, Vec::new(), &names);
    let op = c
        .tabs
        .iter()
        .find(|t| t.id == "minecraft:op_blocks")
        .unwrap();
    assert_eq!(
        op.items
            .iter()
            .filter_map(preset_painting_variant)
            .collect::<Vec<_>>(),
        vec!["test:secret".to_owned()]
    );
    assert_eq!(
        c.search_results("Hidden Art", &names)
            .into_iter()
            .map(|i| preset_painting_variant(&c.search_items()[i]))
            .collect::<Vec<_>>(),
        vec![Some("test:secret".into())]
    );
}

#[test]
fn live_instrument_holders_rebuild_tools_and_search_tabs() {
    let export = serde_json::json!({"schema": 3, "tabs": [
        {
            "id": "minecraft:tools_and_utilities", "type": "CATEGORY", "row": "TOP",
            "column": 0, "title": "Tools & Utilities", "icon": "{count:1,id:\"minecraft:diamond_pickaxe\"}",
            "items": [
                "{count:1,id:\"minecraft:tnt_minecart\"}",
                "{count:1,id:\"minecraft:goat_horn\"}",
                "{components:{\"minecraft:instrument\":\"minecraft:sing_goat_horn\"},count:1,id:\"minecraft:goat_horn\"}",
                "{count:1,id:\"minecraft:music_disc_13\"}"
            ]
        },
        {
            "id": "minecraft:search", "type": "SEARCH", "row": "TOP",
            "column": 5, "title": "Search", "icon": "{count:1,id:\"minecraft:compass\"}",
            "items": [
                "{count:1,id:\"minecraft:tnt_minecart\"}",
                "{count:1,id:\"minecraft:goat_horn\"}",
                "{components:{\"minecraft:instrument\":\"minecraft:sing_goat_horn\"},count:1,id:\"minecraft:goat_horn\"}",
                "{count:1,id:\"minecraft:music_disc_13\"}"
            ],
            "lines": [
                ["Minecart with TNT"],
                ["Goat Horn", "Ponder"],
                ["Goat Horn", "Sing"],
                ["Music Disc"]
            ],
            "tags": [[], [], [], []]
        }
    ]});
    let mut c = Creative::from_json(&export).unwrap();
    c.set_instrument_holders(Some(vec![
        InstrumentHolder {
            id: "minecraft:ponder_goat_horn".into(),
            description: Some(serde_json::json!({"text": "Ponder"})),
        },
        InstrumentHolder {
            id: "test:war_horn".into(),
            description: Some(serde_json::json!({"text": "War Horn"})),
        },
    ]));

    let tools = c
        .tabs
        .iter()
        .find(|t| t.id == "minecraft:tools_and_utilities")
        .unwrap();
    let horns: Vec<(&str, Option<String>)> = tools
        .items
        .iter()
        .map(|s| {
            (
                s.item.as_ref(),
                s.data()
                    .and_then(|d| d.other("minecraft:instrument"))
                    .and_then(|t| crate::save::text(Some(t))),
            )
        })
        .collect();
    assert_eq!(
        horns,
        vec![
            ("minecraft:tnt_minecart", None),
            ("minecraft:goat_horn", None),
            ("minecraft:goat_horn", Some("test:war_horn".into())),
            ("minecraft:music_disc_13", None),
        ]
    );
    let names = Names::default();
    let hits: Vec<Option<String>> = c
        .search_results("War Horn", &names)
        .into_iter()
        .map(|i| horizon_items::items::instrument_id(&c.search_items()[i]))
        .collect();
    assert_eq!(hits, vec![Some("test:war_horn".into())]);
}

#[test]
fn numbered_translation_arguments_are_rendered() {
    let title = serde_json::json!({
        "translate": "pack.title", "fallback": "%2$s %1$s 100%%", "with": ["Moon", "Full"]
    });
    assert_eq!(component_plain(&title, &|_| None), "Full Moon 100%");
}

#[test]
fn live_enchantments_rebuild_ingredients_and_search_tabs() {
    let export = serde_json::json!({"schema": 3, "tabs": [
        {
            "id": "minecraft:ingredients", "type": "CATEGORY", "row": "BOTTOM",
            "column": 3, "title": "Ingredients", "icon": "{count:1,id:\"minecraft:iron_ingot\"}",
            "items": [
                "{count:1,id:\"minecraft:ominous_trial_key\"}",
                "{components:{\"minecraft:stored_enchantments\":{\"minecraft:aqua_affinity\":1}},count:1,id:\"minecraft:enchanted_book\"}"
            ]
        },
        {
            "id": "minecraft:search", "type": "SEARCH", "row": "TOP",
            "column": 5, "title": "Search", "icon": "{count:1,id:\"minecraft:compass\"}",
            "items": [
                "{count:1,id:\"minecraft:ominous_trial_key\"}",
                "{components:{\"minecraft:stored_enchantments\":{\"minecraft:aqua_affinity\":1}},count:1,id:\"minecraft:enchanted_book\"}"
            ],
            "lines": [
                ["Ominous Trial Key"],
                ["Enchanted Book", "Aqua Affinity"]
            ],
            "tags": [[], ["minecraft:bookshelf_books"]]
        }
    ]});
    let vorpal = serde_json::json!({
        "description": {"text": "Vorpal"},
        "supported_items": "minecraft:diamond_sword",
        "weight": 2,
        "max_level": 3,
        "min_cost": {"base": 1, "per_level_above_first": 10},
        "max_cost": {"base": 15, "per_level_above_first": 10},
        "anvil_cost": 4,
        "slots": ["mainhand"]
    });
    let enchantments = Enchantments::default()
        .with_entries([("test:vorpal", &vorpal)])
        .unwrap()
        .unwrap();
    let mut c = Creative::from_json(&export).unwrap();
    c.set_enchantments(Arc::new(enchantments));

    let ingredients = c
        .tabs
        .iter()
        .find(|t| t.id == "minecraft:ingredients")
        .unwrap();
    assert_eq!(ingredients.items.len(), 2);
    assert_eq!(
        ingredients.items[1].stored_enchantments(),
        &[(Arc::from("test:vorpal"), 3)]
    );

    let search_books: Vec<&[(Arc<str>, u32)]> = c
        .search_items()
        .iter()
        .filter(|s| &*s.item == "minecraft:enchanted_book")
        .map(ItemStack::stored_enchantments)
        .collect();
    assert_eq!(
        search_books,
        vec![
            &[(Arc::from("test:vorpal"), 1)][..],
            &[(Arc::from("test:vorpal"), 2)][..],
            &[(Arc::from("test:vorpal"), 3)][..],
        ]
    );
    let names = Names::default();
    assert_eq!(c.search_results("Vorpal", &names).len(), 3);
    assert_eq!(c.search_results("Vorpal III", &names).len(), 1);
    assert_eq!(c.search_results("#bookshelf_books", &names).len(), 3);
}
