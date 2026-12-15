use super::*;

fn approx_width(s: &str) -> f32 {
    s.chars()
        .map(|c| if c == ' ' { 4.0 } else { 6.0 })
        .sum::<f32>()
}

fn test_layout(width_cols: usize, search_y: f32) -> Layout {
    Layout::for_test(width_cols, search_y)
}

fn sprite_well(name: &str, tint: u32, amount: i64, unit: &str) -> ExtraWell {
    let items = horizon_client::items::Items::empty();
    let well = mod_api::RecipeWell::new(
        mod_api::WellIcon::Sprite {
            name: name.into(),
            tint,
        },
        amount,
    )
    .with_unit(unit);
    ExtraWell::new(&items, &well, &|id| id.to_owned(), &approx_width)
}

/// Water and lava keep vanilla's colours, a look's tint wins, anything else is grey.
#[test]
fn a_fluid_has_a_colour() {
    assert_eq!(fluid_tint("minecraft:water", None), 0xFF3F76E4);
    assert_eq!(fluid_tint("minecraft:water", Some(0xFF112233)), 0xFF112233);
    assert_eq!(fluid_tint("mymod:oil", None), 0xFF9A9A9A);
}

/// The results sit in a row after the arrow, numbered after the inputs.
#[test]
fn results_form_a_row_after_the_inputs() {
    let shown = Shown {
        layout: BrowserLayout::Single,
        width: 1,
        height: 1,
        slots: vec![Vec::new(); 4],
        chances: vec![None, Some("25%".into()), None],
        fluid_inputs: Vec::new(),
        fluid_outputs: Vec::new(),
        extra_inputs: Vec::new(),
        extra_outputs: Vec::new(),
        note: String::new(),
        action: None,
    };
    let slots = shown.slot_layout(200.0);
    assert_eq!(slots.slot_pos(0), Some((0.0, 0.0)));
    let r0 = slots.slot_pos(1).unwrap();
    let r1 = slots.slot_pos(2).unwrap();
    let r2 = slots.slot_pos(3).unwrap();
    // One has a chance, so they step wide enough for its text.
    assert_eq!((r1.0 - r0.0, r2.0 - r1.0), (CHANCE_STEP, CHANCE_STEP));
    assert_eq!(r0.1, r2.1);
    assert!(slots.action.0 > r2.0);
}

fn fluid(amount: u32) -> Well {
    mod_platform::__private::part_tests::game_thread();
    Well::new(&mod_api::FluidStack::new(
        mod_api::__private::fluid_key("minecraft:water").unwrap(),
        amount,
    ))
}

/// Inputs past the grid continue in rows under it, and the block grows with them.
#[test]
fn inputs_grow_the_grid_downwards() {
    let shown = Shown {
        layout: BrowserLayout::Grid,
        width: 3,
        height: 3,
        slots: vec![Vec::new(); 16],
        chances: vec![None],
        fluid_inputs: Vec::new(),
        fluid_outputs: Vec::new(),
        extra_inputs: Vec::new(),
        extra_outputs: Vec::new(),
        note: String::new(),
        action: None,
    };
    let slots = shown.slot_layout(200.0);
    assert_eq!(slots.slot_pos(9), Some((0.0, 3.0 * SLOT)));
    assert_eq!(slots.slot_pos(14), Some((2.0 * SLOT, 4.0 * SLOT)));
    assert!(slots.block_height >= 5.0 * SLOT);
}

/// Wells sit under the slots, inputs before outputs, wrapping to the room; a chance
/// is written under its slot, which the block has room for.
#[test]
fn fluid_wells_sit_under_the_slots() {
    let mut shown = Shown {
        layout: BrowserLayout::Single,
        width: 1,
        height: 1,
        slots: vec![Vec::new(); 2],
        chances: vec![Some("10%".into())],
        fluid_inputs: vec![fluid(1000); 3],
        fluid_outputs: vec![fluid(250)],
        extra_inputs: Vec::new(),
        extra_outputs: Vec::new(),
        note: String::new(),
        action: None,
    };
    let block = shown.slot_layout(200.0).block_height;
    assert!(block >= SLOT + CHANCE_TEXT);
    let wells = shown.well_layout(200.0);
    assert!(wells.fluid_input_pos(0).1 >= block);
    assert!(wells.fluid_output_pos(0).1 > wells.fluid_input_pos(0).1);
    assert_eq!(
        wells.fluid_input_pos(1).0 - wells.fluid_input_pos(0).0,
        FLUID_WELL
    );
    assert_eq!(shown.height(200.0), block + wells.used_height + GAP);
    // Too narrow for three: they wrap.
    let wrapped = shown.well_layout(2.0 * FLUID_WELL);
    assert_eq!(
        wrapped.fluid_input_pos(2),
        (0.0, wrapped.fluid_input_pos(0).1 + SLOT + FLUID_TEXT)
    );
    shown.fluid_inputs.clear();
    shown.fluid_outputs.clear();
    assert_eq!(shown.well_layout(200.0).used_height, 0.0);
}

/// In a panel too narrow for the action beside the results, it goes under
/// them, past their chance line; the block has room for it.
#[test]
fn a_fallback_action_sits_below_the_chance_line() {
    let shown = Shown {
        layout: BrowserLayout::Single,
        width: 1,
        height: 1,
        slots: vec![Vec::new(); 2],
        chances: vec![Some("25%".into())],
        fluid_inputs: Vec::new(),
        fluid_outputs: Vec::new(),
        extra_inputs: Vec::new(),
        extra_outputs: Vec::new(),
        note: String::new(),
        action: Some(true),
    };
    let slots = shown.slot_layout(72.0);
    let result = slots.slot_pos(1).unwrap();
    // The chance is written from one pixel under the slot, CHANCE_TEXT tall.
    assert!(
        slots.action.1 >= result.1 + SLOT + CHANCE_TEXT,
        "{:?} under {result:?}",
        slots.action
    );
    assert!(slots.block_height >= slots.action.1 + 12.0);
}

#[test]
fn an_unresolved_fluid_uses_the_unknown_label() {
    mod_platform::__private::initialize().unwrap();
    let handle = mod_api::__private::intern_unresolved_fluid("missing:panel_fluid").unwrap();
    let well = Well::new(&mod_api::FluidStack {
        fluid: mod_api::FluidIdentity::Unresolved(handle),
        amount: 250,
        components: None,
    });
    assert!(well.label.contains("250 mB"));
    assert!(!well.label.contains("Panel Fluid"));
}

/// A well's texts are made once: its amount and its name, which falls back
/// to the prettified path.
#[test]
fn a_well_names_its_fluid_and_amount() {
    mod_platform::__private::part_tests::game_thread();
    let well = Well::new(&mod_api::FluidStack::new(
        mod_api::__private::fluid_key("test:potion").unwrap(),
        250,
    ));
    assert_eq!(well.amount, "250 mB");
    assert_eq!(well.label, "Potion 250 mB");
    assert_eq!(well.tint, 0xFF9A9A9A);
}

/// Too narrow for the wide step, results with chances sit slot to slot and
/// write every other chance a line lower; the block and a fallback action
/// make room for both lines.
#[test]
fn narrow_results_stagger_their_chances() {
    let shown = Shown {
        layout: BrowserLayout::Single,
        width: 1,
        height: 1,
        slots: vec![Vec::new(); 4],
        chances: vec![None, Some("25%".into()), Some("12.5%".into())],
        fluid_inputs: Vec::new(),
        fluid_outputs: Vec::new(),
        extra_inputs: Vec::new(),
        extra_outputs: Vec::new(),
        note: String::new(),
        action: Some(true),
    };
    assert_eq!(shown.result_step(100.0), (SLOT, 2.0));
    let slots = shown.slot_layout(100.0);
    assert_eq!(
        slots.slot_pos(2).unwrap().0 - slots.slot_pos(1).unwrap().0,
        SLOT
    );
    assert!(slots.action.1 >= slots.slot_pos(3).unwrap().1 + SLOT + 2.0 * CHANCE_TEXT);
    assert!(slots.block_height >= slots.slot_pos(3).unwrap().1 + SLOT + 2.0 * CHANCE_TEXT);
    assert_eq!(shown.result_step(200.0), (CHANCE_STEP, 1.0));
}

#[test]
fn wrapped_results_and_action_fit_inside_the_panel() {
    let shown = Shown {
        layout: BrowserLayout::Grid,
        width: 3,
        height: 3,
        slots: vec![Vec::new(); 13],
        chances: vec![None; 4],
        fluid_inputs: Vec::new(),
        fluid_outputs: Vec::new(),
        extra_inputs: Vec::new(),
        extra_outputs: Vec::new(),
        note: String::new(),
        action: Some(true),
    };
    for width in [36.0, 54.0, 144.0] {
        let slots = shown.slot_layout(width);
        for i in 9..13 {
            let (x, y) = slots.slot_pos(i).unwrap();
            assert!(x >= 0.0 && x + SLOT <= width);
            assert!(y + SLOT <= slots.action.1);
        }
        assert!(slots.action.0 + 12.0 <= width);
        assert!(slots.action.1 + 12.0 <= slots.block_height);
    }
}

/// Without a chance the results sit slot to slot, as a crafting result does.
#[test]
fn results_without_chances_step_by_a_slot() {
    let shown = Shown {
        layout: BrowserLayout::Single,
        width: 1,
        height: 1,
        slots: vec![Vec::new(); 3],
        chances: vec![None, None],
        fluid_inputs: Vec::new(),
        fluid_outputs: Vec::new(),
        extra_inputs: Vec::new(),
        extra_outputs: Vec::new(),
        note: String::new(),
        action: None,
    };
    let slots = shown.slot_layout(200.0);
    assert_eq!(
        slots.slot_pos(2).unwrap().0 - slots.slot_pos(1).unwrap().0,
        SLOT
    );
}

#[test]
fn chance_and_fluid_names_read_well() {
    assert_eq!(chance_text(25.0), "25%");
    assert_eq!(chance_text(12.5), "12.5%");
}

/// Extra wells flow seamlessly after fluid wells (inputs before outputs),
/// wrap to the panel width, and contribute to recipe height.
#[test]
fn extra_wells_flow_after_fluid_wells_and_wrap() {
    let shown = Shown {
        layout: BrowserLayout::Single,
        width: 1,
        height: 1,
        slots: vec![Vec::new(); 2],
        chances: vec![None],
        fluid_inputs: vec![fluid(1000)],
        fluid_outputs: Vec::new(),
        extra_inputs: vec![
            sprite_well("energy", 0xFF00CCFF, 500, "FE"),
            sprite_well("gas", 0xFF88FF44, 250, "mB"),
        ],
        extra_outputs: vec![sprite_well("slag", 0xFFAA8866, 10, "")],
        note: String::new(),
        action: None,
    };
    // Wide enough for 3 wells per row: fluid input 0 + extra inputs 0, 1 share row 0;
    // extra output 0 starts on row 1.
    let wells = shown.well_layout(3.0 * FLUID_WELL);
    assert_eq!(wells.fluid_input_pos(0).0, 0.0);
    assert_eq!(wells.extra_input_pos(0).0, FLUID_WELL);
    assert_eq!(wells.extra_input_pos(1).0, 2.0 * FLUID_WELL);
    assert_eq!(wells.extra_input_pos(0).1, wells.fluid_input_pos(0).1);
    assert_eq!(
        wells.extra_output_pos(0),
        (0.0, wells.fluid_input_pos(0).1 + SLOT + FLUID_TEXT)
    );
    // Narrow (2 per row): extra input 1 wraps to row 1, extra output 0 moves to row 2.
    let narrow = shown.well_layout(2.0 * FLUID_WELL);
    assert_eq!(
        narrow.extra_input_pos(1),
        (0.0, narrow.fluid_input_pos(0).1 + SLOT + FLUID_TEXT)
    );
    assert_eq!(
        narrow.extra_output_pos(0),
        (0.0, narrow.fluid_input_pos(0).1 + 2.0 * (SLOT + FLUID_TEXT))
    );
}

/// 64-bit amounts compact cleanly to fit well width while preserving exact
/// hover values, and zero omits amount/unit text.
#[test]
fn extra_well_amounts_compact_and_preserve_exact_hover() {
    mod_platform::__private::part_tests::game_thread();
    let items = horizon_client::items::Items::empty();

    let zero = mod_api::RecipeWell::new(
        mod_api::WellIcon::Sprite {
            name: "energy".into(),
            tint: 0xFFFFAA00,
        },
        0,
    )
    .with_unit("FE");
    let resolved_zero = ExtraWell::new(&items, &zero, &|id| id.to_owned(), &approx_width);
    assert_eq!(resolved_zero.amount, "");
    assert_eq!(resolved_zero.exact_amount, "");
    assert!(resolved_zero.tooltip_value().is_none());

    let big = mod_api::RecipeWell::new(
        mod_api::WellIcon::Sprite {
            name: "energy".into(),
            tint: 0xFFFFAA00,
        },
        1_500_000,
    )
    .with_unit("FE");
    let resolved_big = ExtraWell::new(&items, &big, &|id| id.to_owned(), &approx_width);
    assert!(
        approx_width(&resolved_big.amount) <= WELL_TEXT_WIDTH,
        "compact amount {:?} should fit in {WELL_TEXT_WIDTH}px",
        resolved_big.amount
    );
    assert_eq!(resolved_big.exact_amount, "1500000 FE");
    assert!(matches!(
        resolved_big.tooltip_value(),
        Some(BrowserTooltip::Text(ref t)) if t == "1500000 FE"
    ));

    // Empty unit defaults to "mB" for WellIcon::Fluid and bare digits for Sprite.
    let fluid_well = mod_api::RecipeWell::new(
        mod_api::WellIcon::Fluid(mod_api::FluidStack::new(
            mod_api::__private::fluid_key("minecraft:water").unwrap(),
            250,
        )),
        250,
    );
    let resolved_fluid = ExtraWell::new(&items, &fluid_well, &|id| id.to_owned(), &approx_width);
    assert_eq!(resolved_fluid.amount, "250 mB");
    assert_eq!(resolved_fluid.exact_amount, "250 mB");
    assert!(matches!(
        resolved_fluid.tooltip_value(),
        Some(BrowserTooltip::Fluid(_))
    ));

    let bare = mod_api::RecipeWell::new(
        mod_api::WellIcon::Sprite {
            name: "chem".into(),
            tint: 0xFF00FF00,
        },
        42,
    );
    let resolved_bare = ExtraWell::new(&items, &bare, &|id| id.to_owned(), &approx_width);
    assert_eq!(resolved_bare.amount, "42");
    assert_eq!(resolved_bare.exact_amount, "42");

    // Custom tooltip overrides icon default.
    let custom = fluid_well.with_tooltip(vec![
        mod_api::Text::literal("Hydrogen"),
        mod_api::Text::literal("250 mB"),
    ]);
    let resolved_custom = ExtraWell::new(&items, &custom, &|id| id.to_owned(), &approx_width);
    assert!(matches!(
        resolved_custom.tooltip_value(),
        Some(BrowserTooltip::Lines(ref lines)) if lines.len() == 2
    ));
}

/// Hover hit-testing shares viewport clipping, indexes extra wells after
/// kept slots and results, distinguishes item vs non-item extra wells, and
/// splits tall single recipes across overlapping vertical slices.
#[test]
fn hover_indexing_and_tall_recipe_slicing() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    mod_api::__private::resolve_items(["minecraft:stone"]).unwrap();
    let stone = BrowserStack {
        item: mod_api::__private::item_key("minecraft:stone").unwrap(),
        count: 1,
        components: String::new(),
    };
    let stone_item = ItemStack {
        stack_id: horizon_core::provenance::StackId::NONE,
        item: "minecraft:stone".into(),
        count: 1,
        damage: 0,
        extra: None,
    };
    let resolved_item_well = ExtraWell {
        icon: ExtraWellIcon::Item(Some((stone.clone(), stone_item.clone()))),
        amount: "1".into(),
        exact_amount: "1".into(),
        tooltip: Vec::new(),
        label: "Stone 1".into(),
    };
    let unresolved_item_well = ExtraWell {
        icon: ExtraWellIcon::Item(None),
        amount: "1".into(),
        exact_amount: "1".into(),
        tooltip: Vec::new(),
        label: "1".into(),
    };
    let shown = Shown {
        layout: BrowserLayout::Single,
        width: 1,
        height: 1,
        slots: vec![
            vec![(stone.clone(), stone_item.clone())],
            vec![(stone.clone(), stone_item)],
        ],
        chances: vec![None],
        fluid_inputs: Vec::new(),
        fluid_outputs: Vec::new(),
        extra_inputs: vec![
            resolved_item_well,
            unresolved_item_well,
            sprite_well("energy", 0xFF00CCFF, 1000, "FE"),
        ],
        extra_outputs: vec![sprite_well("gas", 0xFF88FF44, 50, "mB")],
        note: String::new(),
        action: None,
    };
    let pages = Pages {
        title: "Test".into(),
        tabs: Vec::new(),
        tab: 0,
        recipes: vec![shown],
        page: 0,
        since: Instant::now(),
        cache: RefCell::new(None),
    };

    // Tall enough viewport: 1 slice, all wells visible.
    let layout = test_layout(8, 220.0);
    let cached = pages.cached(&layout);
    assert_eq!(cached.slices.len(), 1);
    let top = cached.top;
    let wells = pages.recipes[0].well_layout(layout.width());
    drop(cached);

    // Input slot = 0, result slot = 1, extra inputs = 2, 3, 4, extra output = 5.
    let (ex0_x, ex0_y) = wells.extra_input_pos(0);
    match pages.hover_at(&layout, (ex0_x + 4.0, top + ex0_y + 4.0)) {
        Some(RecipeHover::ExtraWell {
            recipe: 0,
            slot: 2,
            well,
        }) => {
            assert!(well.clickable());
            assert_eq!(well.click_stack(), Some(stone.clone()));
            assert!(well.pointed_stack().is_some());
        }
        _ => panic!("expected resolved item extra input well at slot 2"),
    }

    // Unresolved item extra well (index 3) is non-clickable and has no pointed stack.
    let (ex1_x, ex1_y) = wells.extra_input_pos(1);
    match pages.hover_at(&layout, (ex1_x + 4.0, top + ex1_y + 4.0)) {
        Some(RecipeHover::ExtraWell {
            recipe: 0,
            slot: 3,
            well,
        }) => {
            assert!(!well.clickable());
            assert!(well.pointed_stack().is_none());
        }
        _ => panic!("expected unresolved item extra input well at slot 3"),
    }

    // Non-item sprite extra input well (index 4) is clickable with stack = None.
    let (ex2_x, ex2_y) = wells.extra_input_pos(2);
    match pages.hover_at(&layout, (ex2_x + 4.0, top + ex2_y + 4.0)) {
        Some(RecipeHover::ExtraWell {
            recipe: 0,
            slot: 4,
            well,
        }) => {
            assert!(well.clickable());
            assert_eq!(well.click_stack(), None);
            assert!(well.pointed_stack().is_none());
        }
        _ => panic!("expected sprite extra input well at slot 4"),
    }

    // Extra output well (index 5).
    let (out0_x, out0_y) = wells.extra_output_pos(0);
    match pages.hover_at(&layout, (out0_x + 4.0, top + out0_y + 4.0)) {
        Some(RecipeHover::ExtraWell {
            recipe: 0,
            slot: 5,
            well,
        }) => {
            assert!(well.clickable());
            assert_eq!(well.click_stack(), None);
        }
        _ => panic!("expected sprite extra output well at slot 5"),
    }

    // A 30-pixel viewport must show each icon and amount together on some page.
    let tight = test_layout(3, 20.0 + TITLE + 30.0 + 4.0);
    let wells = pages.recipes[0].well_layout(tight.width());
    let slices = pages.cached(&tight);
    for i in 0..3 {
        let y = wells.extra_input_pos(i).1;
        assert!(slices.slices.iter().any(|slice| {
            slice.offset <= y && y + SLOT + FLUID_TEXT <= slice.offset + 30.0
        }));
    }
    drop(slices);

    // Short viewport forces vertical slicing and clips hover outside viewport.
    let short = test_layout(3, 92.0);
    let cached_short = pages.cached(&short);
    assert!(
        cached_short.slices.len() >= 2,
        "tall recipe should split across overlapping vertical slices"
    );
    assert!(cached_short.slices[1].offset > 0.0);
    let bottom = cached_short.bottom;
    drop(cached_short);
    // Pointer below the viewport (over the search box) must not hit anything.
    assert!(pages.hover_at(&short, (4.0, bottom + 2.0)).is_none());
}
