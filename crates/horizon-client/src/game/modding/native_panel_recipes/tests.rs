use super::super::native_panel::{fluid_in_area, panel_key_event};
use super::*;

fn approx_width(s: &str) -> f32 {
    s.chars()
        .map(|c| if c == ' ' { 4.0 } else { 6.0 })
        .sum::<f32>()
}

fn test_layout(width_cols: usize, search_y: f32) -> Layout {
    Layout::for_test(width_cols, search_y)
}

#[expect(
    clippy::too_many_arguments,
    reason = "test helper mirrors the Shown fields"
)]
fn shown(
    layout: BrowserLayout,
    width: usize,
    height: usize,
    slots: Vec<Vec<(BrowserStack, ItemStack)>>,
    chances: Vec<Option<String>>,
    fluid_inputs: Vec<Well>,
    fluid_outputs: Vec<Well>,
    extra_inputs: Vec<ExtraWell>,
    extra_outputs: Vec<ExtraWell>,
    note: String,
    action: Option<bool>,
) -> Shown {
    let results = chances.len();
    let inputs = slots.len().saturating_sub(results);
    let sent = BrowserRecipe {
        layout,
        width: width as u32,
        height: height as u32,
        slots: slots[..inputs]
            .iter()
            .map(|cycle| cycle.iter().map(|(sent, _)| sent.clone()).collect())
            .collect(),
        results: slots[inputs..]
            .iter()
            .map(|cycle| BrowserResult {
                stacks: cycle.iter().map(|(sent, _)| sent.clone()).collect(),
                chance: None,
            })
            .collect(),
        fluid_inputs: fluid_inputs.iter().map(|well| well.stack.clone()).collect(),
        fluid_outputs: fluid_outputs
            .iter()
            .map(|well| well.stack.clone())
            .collect(),
        extra_inputs: Vec::new(),
        extra_outputs: Vec::new(),
        note: note.clone(),
        action,
    };
    let slot_count = slots.len();
    let fluid_input_count = fluid_inputs.len();
    let fluid_output_count = fluid_outputs.len();
    let extra_input_count = extra_inputs.len();
    let extra_output_count = extra_outputs.len();
    Shown {
        sent,
        layout,
        width,
        height,
        chances,
        slot_count,
        fluid_input_count,
        fluid_output_count,
        extra_input_count,
        extra_output_count,
        note,
        action,
        resolved: RefCell::new(Some(Resolved {
            slots,
            fluid_inputs,
            fluid_outputs,
            extra_inputs,
            extra_outputs,
        })),
    }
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
    let shown = shown(
        BrowserLayout::Single,
        1,
        1,
        vec![Vec::new(); 4],
        vec![None, Some("25%".into()), None],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        String::new(),
        None,
    );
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
    let shown = shown(
        BrowserLayout::Grid,
        3,
        3,
        vec![Vec::new(); 16],
        vec![None],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        String::new(),
        None,
    );
    let slots = shown.slot_layout(200.0);
    assert_eq!(slots.slot_pos(9), Some((0.0, 3.0 * SLOT)));
    assert_eq!(slots.slot_pos(14), Some((2.0 * SLOT, 4.0 * SLOT)));
    assert!(slots.block_height >= 5.0 * SLOT);
}

/// Wells sit under the slots, inputs before outputs, wrapping to the room; a chance
/// is written under its slot, which the block has room for.
#[test]
fn fluid_wells_sit_under_the_slots() {
    let mut shown = shown(
        BrowserLayout::Single,
        1,
        1,
        vec![Vec::new(); 2],
        vec![Some("10%".into())],
        vec![fluid(1000); 3],
        vec![fluid(250)],
        Vec::new(),
        Vec::new(),
        String::new(),
        None,
    );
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
    shown.fluid_input_count = 0;
    shown.fluid_output_count = 0;
    assert_eq!(shown.well_layout(200.0).used_height, 0.0);
}

/// In a panel too narrow for the action beside the results, it goes under
/// them, past their chance line; the block has room for it.
#[test]
fn a_fallback_action_sits_below_the_chance_line() {
    let shown = shown(
        BrowserLayout::Single,
        1,
        1,
        vec![Vec::new(); 2],
        vec![Some("25%".into())],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        String::new(),
        Some(true),
    );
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
    let shown = shown(
        BrowserLayout::Single,
        1,
        1,
        vec![Vec::new(); 4],
        vec![None, Some("25%".into()), Some("12.5%".into())],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        String::new(),
        Some(true),
    );
    assert_eq!(shown.result_step(100.0, 50.0), (SLOT, 2.0));
    let slots = shown.slot_layout(100.0);
    assert_eq!(
        slots.slot_pos(2).unwrap().0 - slots.slot_pos(1).unwrap().0,
        SLOT
    );
    assert!(slots.action.1 >= slots.slot_pos(3).unwrap().1 + SLOT + 2.0 * CHANCE_TEXT);
    assert!(slots.block_height >= slots.slot_pos(3).unwrap().1 + SLOT + 2.0 * CHANCE_TEXT);
    assert_eq!(shown.result_step(200.0, 50.0), (CHANCE_STEP, 1.0));
}

#[test]
fn wrapped_results_and_action_fit_inside_the_panel() {
    let shown = shown(
        BrowserLayout::Grid,
        3,
        3,
        vec![Vec::new(); 13],
        vec![None; 4],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        String::new(),
        Some(true),
    );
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
    let shown = shown(
        BrowserLayout::Single,
        1,
        1,
        vec![Vec::new(); 3],
        vec![None, None],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        String::new(),
        None,
    );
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
    let shown = shown(
        BrowserLayout::Single,
        1,
        1,
        vec![Vec::new(); 2],
        vec![None],
        vec![fluid(1000)],
        Vec::new(),
        vec![
            sprite_well("energy", 0xFF00CCFF, 500, "FE"),
            sprite_well("gas", 0xFF88FF44, 250, "mB"),
        ],
        vec![sprite_well("slag", 0xFFAA8866, 10, "")],
        String::new(),
        None,
    );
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
    let shown = shown(
        BrowserLayout::Single,
        1,
        1,
        vec![
            vec![(stone.clone(), stone_item.clone())],
            vec![(stone.clone(), stone_item)],
        ],
        vec![None],
        Vec::new(),
        Vec::new(),
        vec![
            resolved_item_well,
            unresolved_item_well,
            sprite_well("energy", 0xFF00CCFF, 1000, "FE"),
        ],
        vec![sprite_well("gas", 0xFF88FF44, 50, "mB")],
        String::new(),
        None,
    );
    let pages = Pages {
        title: "Test".into(),
        tabs: Vec::new(),
        tab: 0,
        tab_anchor: 0,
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
        assert!(
            slices
                .slices
                .iter()
                .any(|slice| { slice.offset <= y && y + SLOT + FLUID_TEXT <= slice.offset + 30.0 })
        );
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

/// A page's recipe is cut to 9 x 9 and 81 slots; one with fewer slots than cells keeps its count,
/// so a click still reports results after the slots the mod gave.
#[test]
fn a_recipe_page_keeps_grids_up_to_nine_by_nine() {
    let view = |side, slots| BrowserRecipe {
        layout: BrowserLayout::Grid,
        width: side,
        height: side,
        slots: vec![Vec::new(); slots],
        results: Vec::new(),
        fluid_inputs: Vec::new(),
        fluid_outputs: Vec::new(),
        extra_inputs: Vec::new(),
        extra_outputs: Vec::new(),
        note: String::new(),
        action: None,
    };
    let page = RecipePage::new(
        "Grid",
        Vec::new(),
        0,
        vec![view(9, 81), view(12, 144), view(3, 1)],
    )
    .unwrap();
    let seen: Vec<_> = page
        .recipes
        .iter()
        .map(|r| (r.width, r.height, r.slots.len()))
        .collect();
    assert_eq!(seen, [(9, 9, 81), (9, 9, 81), (3, 3, 1)]);
}

/// Every cell of a 9 x 9 grid is inside the panel and is the one its middle hits, with 18 px cells
/// where they fit and smaller ones in a narrower panel.
#[test]
fn a_nine_by_nine_grid_fits_and_hits_its_cells() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    mod_api::__private::resolve_items(["minecraft:stone"]).unwrap();
    let stone = BrowserStack {
        item: mod_api::__private::item_key("minecraft:stone").unwrap(),
        count: 1,
        components: String::new(),
    };
    let pages = Pages {
        title: "Grid".into(),
        tabs: Vec::new(),
        tab: 0,
        tab_anchor: 0,
        recipes: vec![shown(
            BrowserLayout::Grid,
            9,
            9,
            vec![vec![(stone, ItemStack::new("minecraft:stone", 1))]; 82],
            vec![None],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            String::new(),
            None,
        )],
        page: 0,
        since: Instant::now(),
        cache: RefCell::new(None),
    };
    for (columns, side) in [(12, 18.0), (9, 18.0), (5, 10.0)] {
        let layout = test_layout(columns, 400.0);
        let top = pages.cached(&layout).top;
        let slots = pages.recipes[0].slot_layout(layout.width());
        for k in 0..82 {
            let (x, y) = slots.slot_pos(k).unwrap();
            let size = if k < 81 { side } else { 18.0 };
            assert!(x + size <= layout.width(), "slot {k} of {columns} columns");
            let middle = (layout.grid.0 + x + size / 2.0, top + y + size / 2.0);
            assert!(
                matches!(pages.hover_at(&layout, middle), Some(RecipeHover::Slot { slot, .. }) if slot == k),
                "slot {k} of {columns} columns"
            );
        }
    }
}

fn dummy_stack() -> BrowserStack {
    BrowserStack {
        item: mod_api::__private::item_key("minecraft:stone").unwrap(),
        count: 1,
        components: String::new(),
    }
}

fn dummy_view(results: usize) -> BrowserRecipe {
    BrowserRecipe {
        layout: BrowserLayout::Single,
        width: 1,
        height: 1,
        slots: vec![Vec::new()],
        results: (0..results)
            .map(|_| BrowserResult {
                stacks: Vec::new(),
                chance: None,
            })
            .collect(),
        fluid_inputs: Vec::new(),
        fluid_outputs: Vec::new(),
        extra_inputs: Vec::new(),
        extra_outputs: Vec::new(),
        note: String::new(),
        action: None,
    }
}

fn shown_results(n: usize, chance: Option<&str>, action: Option<bool>) -> Shown {
    shown(
        BrowserLayout::Single,
        1,
        1,
        vec![Vec::new(); 1 + n],
        vec![chance.map(str::to_owned); n],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        String::new(),
        action,
    )
}

/// RecipePage keeps 64 tabs and 12 results, cutting the 65th tab and 13th result.
#[test]
fn a_recipe_page_keeps_sixty_four_tabs_and_twelve_results() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    mod_api::__private::resolve_items(["minecraft:stone"]).unwrap();
    let tabs = vec![dummy_stack(); 65];
    let page = RecipePage::new("Cats", tabs, 40, vec![dummy_view(13)]).unwrap();
    assert_eq!(page.tabs.len(), 64);
    assert!(page.tabs.capacity() <= 64, "truncation releases the rest");
    assert_eq!(page.tab, 40);
    assert_eq!(page.recipes[0].results.len(), 12);
}

/// Twenty tabs wrap onto a second row, and recipes start below the last tab row.
#[test]
fn twenty_tabs_wrap_and_recipes_start_below_them() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    mod_api::__private::resolve_items(["minecraft:stone"]).unwrap();
    let stack = dummy_stack();
    let pages = Pages {
        title: "Tabs".into(),
        tabs: vec![(stack, None); 20],
        tab: 0,
        tab_anchor: 0,
        recipes: vec![shown_results(1, None, None)],
        page: 0,
        since: Instant::now(),
        cache: RefCell::new(None),
    };
    let layout = test_layout(9, 400.0);
    let places = tab_page(&pages, &layout).places;
    assert_eq!(places.len(), 20);
    let per_row = ((layout.width() / TAB).floor() as usize).max(1);
    assert!(per_row < 20, "nine columns must wrap twenty tabs");
    assert_eq!(places[0].1, places[per_row - 1].1);
    assert!(places[per_row].1 > places[0].1);
    let last = places.last().unwrap();
    assert_eq!(recipes_top(&pages, &layout), last.1 + TAB + 3.0);

    let mut pages = pages;
    pages.tabs.resize(64, (dummy_stack(), None));
    pages.recipes[0]
        .resolved
        .borrow_mut()
        .as_mut()
        .unwrap()
        .slots[1]
        .push((dummy_stack(), ItemStack::new("minecraft:stone", 1)));
    let layout = test_layout(5, 214.0);
    for _ in 0..64 {
        let view = tab_page(&pages, &layout);
        if view.first + view.places.len() == 64 {
            break;
        }
        pages.tab_anchor = view.next.unwrap().1;
    }
    let view = tab_page(&pages, &layout);
    assert_eq!(view.first + view.places.len(), 64);
    assert_eq!(view.next.unwrap().1, 0);
    assert!(matches!(
        pages.hover_at(&layout, (59.0, view.bottom + 9.0)),
        Some(RecipeHover::Slot { slot: 1, .. })
    ));
}

/// Results past the panel width wrap onto a second row under the first result,
/// slot indices continue, and the block holds every row so wells and the note
/// start below the last row.
#[test]
fn results_wrap_under_the_first_result_and_grow_the_block() {
    let mut shown = shown_results(8, None, None);
    shown.note = "n".into();
    shown.fluid_input_count = 1;
    let room = 90.0;
    let slots = shown.slot_layout(room);
    let first = slots.slot_pos(1).unwrap();
    assert_eq!(first, (50.0, 0.0));
    for j in 0..8 {
        assert_eq!(
            slots.slot_pos(1 + j),
            Some((50.0 + (j % 2) as f32 * 18.0, (j / 2) as f32 * 18.0))
        );
    }
    let last = slots.slot_pos(8).unwrap();
    assert!(slots.block_height >= last.1 + SLOT);
    let wells = shown.well_layout(room);
    assert!(wells.fluid_input_pos(0).1 >= slots.block_height);
    assert!(shown.height(room) >= slots.block_height + wells.used_height + 11.0);
}

/// On a narrow panel, wrapped chance text staggers and the action sits under
/// the last row without overlapping a result.
#[test]
fn narrow_wrapped_chances_stagger_and_the_action_sits_under_the_last_row() {
    let shown = shown_results(12, Some("25%"), Some(true));
    let room = 90.0;
    let slots = shown.slot_layout(room);
    assert!(slots.chance_lines >= 1.0);
    let first = slots.slot_pos(1).unwrap();
    let last = slots.slot_pos(12).unwrap();
    assert!(last.1 > first.1, "twelve results wrap on a 90 px panel");
    assert_eq!(slots.slot_pos(1 + slots.result_columns).unwrap().0, first.0);
    if slots.chance_lines > 1.0 {
        assert!(slots.block_height >= last.1 + SLOT + 2.0 * CHANCE_TEXT);
    }
    assert!(slots.action.1 >= last.1 + SLOT);
    for k in 1..=12 {
        let (x, y) = slots.slot_pos(k).unwrap();
        let overlap = slots.action.0 < x + SLOT
            && slots.action.0 + 12.0 > x
            && slots.action.1 < y + SLOT
            && slots.action.1 + 12.0 > y;
        assert!(!overlap, "action overlaps result {k}");
    }
    assert!(slots.action.0 + 12.0 <= room);
    assert!(slots.block_height >= slots.action.1 + 12.0);
}

fn resolve_panel_fluids() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    mod_api::__private::resolve_items(["minecraft:stone"]).unwrap();
    mod_api::__private::resolve_fluids(
        &["minecraft:water", "minecraft:lava"],
        &horizon_world::fluid::FluidKind::ALL.map(|kind| kind.name()),
    )
    .unwrap();
}

fn stone_pair() -> (BrowserStack, ItemStack) {
    let stone = BrowserStack {
        item: mod_api::__private::item_key("minecraft:stone").unwrap(),
        count: 1,
        components: String::new(),
    };
    let item = ItemStack {
        stack_id: horizon_core::provenance::StackId::NONE,
        item: "minecraft:stone".into(),
        count: 1,
        damage: 0,
        extra: None,
    };
    (stone, item)
}

fn lava(amount: u32) -> Well {
    Well::new(&mod_api::FluidStack::new(
        mod_api::__private::fluid_key("minecraft:lava").unwrap(),
        amount,
    ))
}

fn fluid_extra_well(amount: u32) -> ExtraWell {
    let items = horizon_client::items::Items::empty();
    let well = mod_api::RecipeWell::new(
        mod_api::WellIcon::Fluid(mod_api::FluidStack::new(
            mod_api::__private::fluid_key("minecraft:water").unwrap(),
            amount,
        )),
        amount as i64,
    );
    ExtraWell::new(&items, &well, &|id| id.to_owned(), &approx_width)
}

fn pages_of(shown: Shown) -> Pages {
    Pages {
        title: "Test".into(),
        tabs: Vec::new(),
        tab: 0,
        tab_anchor: 0,
        recipes: vec![shown],
        page: 0,
        since: Instant::now(),
        cache: RefCell::new(None),
    }
}

fn hover_mid(pages: &Pages, layout: &Layout, pos: (f32, f32), top: f32) -> RecipeHover {
    pages
        .hover_at(layout, (pos.0 + 4.0, top + pos.1 + 4.0))
        .expect("hover a well")
}

/// Clicks on plain fluid input and output wells report `SlotClicked` at the
/// appended indices, for both left and right clicks.
#[test]
fn fluid_well_clicks_use_appended_slot_indices() {
    resolve_panel_fluids();
    let (stone, stone_item) = stone_pair();
    let shown = shown(
        BrowserLayout::Single,
        1,
        1,
        vec![
            vec![(stone.clone(), stone_item.clone())],
            vec![(stone, stone_item)],
        ],
        vec![None],
        vec![fluid(1000)],
        vec![lava(250)],
        Vec::new(),
        Vec::new(),
        String::new(),
        None,
    );
    // slots+results = 2, no extras: fluid input 2, fluid output 3.
    assert_eq!(shown.fluid_input_slot(0), 2);
    assert_eq!(shown.fluid_output_slot(0), 3);
    let pages = pages_of(shown);
    let layout = test_layout(8, 220.0);
    let top = pages.cached(&layout).top;
    let wells = pages.recipes[0].well_layout(layout.width());

    let input = hover_mid(&pages, &layout, wells.fluid_input_pos(0), top);
    match &input {
        RecipeHover::FluidWell {
            recipe: 0,
            slot: 2,
            fluid,
        } => {
            assert_eq!(fluid.amount, 1000);
        }
        other => panic!("expected fluid input at slot 2, got {}", hover_kind(other)),
    }
    for right in [false, true] {
        assert_eq!(
            recipe_hover_click(
                hover_mid(&pages, &layout, wells.fluid_input_pos(0), top),
                right
            ),
            Some(BrowserEvent::SlotClicked {
                recipe: 0,
                slot: 2,
                stack: None,
                right,
            })
        );
        assert_eq!(
            recipe_hover_click(
                hover_mid(&pages, &layout, wells.fluid_output_pos(0), top),
                right
            ),
            Some(BrowserEvent::SlotClicked {
                recipe: 0,
                slot: 3,
                stack: None,
                right,
            })
        );
    }
}

/// Fluid wells register as enabled slot-square buttons labelled with their
/// recipe and slot, so duplicate fluids stay distinct and match their target.
#[test]
fn fluid_wells_record_as_enabled_slot_widgets() {
    resolve_panel_fluids();
    let (stone, stone_item) = stone_pair();
    let shown = shown(
        BrowserLayout::Single,
        1,
        1,
        vec![
            vec![(stone.clone(), stone_item.clone())],
            vec![(stone, stone_item)],
        ],
        vec![None],
        vec![fluid(1000), fluid(1000)],
        vec![fluid(1000)],
        Vec::new(),
        Vec::new(),
        String::new(),
        None,
    );
    assert_eq!(shown.fluid_input_slot(0), 2);
    assert_eq!(shown.fluid_input_slot(1), 3);
    assert_eq!(shown.fluid_output_slot(0), 4);
    drop(horizon_client::widgets::take());
    let pages = pages_of(shown);
    let layout = test_layout(8, 220.0);
    let top = pages.cached(&layout).top;
    let wells = pages.recipes[0].well_layout(layout.width());
    let resolved = pages.recipes[0].resolved.borrow();
    let resolved = resolved.as_ref().unwrap();
    let r = &pages.recipes[0];
    assert_eq!(
        resolved.fluid_inputs[0].label,
        resolved.fluid_inputs[1].label
    );
    assert_eq!(
        resolved.fluid_inputs[0].label,
        resolved.fluid_outputs[0].label
    );
    let entries = [
        (
            wells.fluid_input_pos(0),
            r.fluid_input_slot(0),
            &resolved.fluid_inputs[0].label,
        ),
        (
            wells.fluid_input_pos(1),
            r.fluid_input_slot(1),
            &resolved.fluid_inputs[1].label,
        ),
        (
            wells.fluid_output_pos(0),
            r.fluid_output_slot(0),
            &resolved.fluid_outputs[0].label,
        ),
    ];
    for &((x, y), slot, label) in &entries {
        record_fluid_well_widget(label, (0, slot), x, top + y);
    }
    horizon_client::widgets::end_frame(1);

    let rects: Vec<[f32; 4]> = entries
        .iter()
        .map(|((x, y), _, _)| [*x, top + *y, SLOT, SLOT])
        .collect();
    let widgets = horizon_client::widgets::last();
    assert_eq!(widgets.len(), 3);
    for (widget, rect) in widgets.iter().zip(&rects) {
        assert!(widget.enabled);
        assert_eq!(widget.kind, horizon_client::widgets::Kind::Button);
        assert_eq!([widget.x, widget.y, widget.w, widget.h], *rect);
    }
    let labels: Vec<&str> = widgets.iter().map(|w| w.label.as_str()).collect();
    for (label, suffix) in labels.iter().zip([" 0:2", " 0:3", " 0:4"]) {
        assert!(
            label.ends_with(suffix),
            "{label:?} does not end with {suffix:?}"
        );
    }
    for (i, a) in labels.iter().enumerate() {
        for b in &labels[i + 1..] {
            assert_ne!(a, b, "duplicate well labels collide");
        }
    }
    let targets = horizon_client::widgets::last_targets();
    assert_eq!(targets.len(), 3);
    for (target, rect) in targets.iter().zip(&rects) {
        assert_eq!(target.rect, *rect);
        assert_eq!(target.kind, horizon_client::widgets::Kind::Button);
    }
    let labelled = horizon_client::widgets::last_labelled();
    let nodes = horizon_client::widgets::tree(&labelled, &targets, None);
    assert_eq!(nodes.len(), 3);
    for node in &nodes {
        assert!(node.label.is_some(), "unlabelled node: {node:?}");
        assert!(node.enabled, "disabled node: {node:?}");
    }
    for ((x, y), slot, _) in &entries {
        let centre = (*x + SLOT / 2.0, top + *y + SLOT / 2.0);
        let Some(hover) = pages.hover_at(&layout, centre) else {
            panic!("no well under the centre of ({x}, {y})");
        };
        assert_eq!(
            recipe_hover_click(hover, false),
            Some(BrowserEvent::SlotClicked {
                recipe: 0,
                slot: *slot as u32,
                stack: None,
                right: false,
            })
        );
    }
}

/// Existing slot, result and extra-well indices stay put; kept fluid wells
/// follow them, counting empty item slots.
#[test]
fn fluid_well_indices_follow_slots_results_and_extra_wells() {
    resolve_panel_fluids();
    let (stone, stone_item) = stone_pair();
    // A two-wide grid, so both input slots are positioned: `Single` only
    // positions input 0, and the filled slot 1 could not be hovered.
    let shown = shown(
        BrowserLayout::Grid,
        2,
        1,
        vec![
            Vec::new(),
            vec![(stone.clone(), stone_item.clone())],
            vec![(stone, stone_item)],
        ],
        vec![None],
        vec![fluid(1000)],
        vec![lava(250)],
        vec![sprite_well("energy", 0xFF00CCFF, 1000, "FE")],
        vec![sprite_well("gas", 0xFF88FF44, 50, "mB")],
        String::new(),
        None,
    );
    // empty slot 0, filled slot 1, result 2, extra in 3, extra out 4,
    // fluid in 5, fluid out 6.
    assert_eq!(shown.fluid_input_slot(0), 5);
    assert_eq!(shown.fluid_output_slot(0), 6);
    let pages = pages_of(shown);
    let layout = test_layout(8, 260.0);
    let top = pages.cached(&layout).top;
    let wells = pages.recipes[0].well_layout(layout.width());
    let slots = pages.recipes[0].slot_layout(layout.width());

    let filled = slots.slot_pos(1).unwrap();
    match pages.hover_at(&layout, (filled.0 + 4.0, top + filled.1 + 4.0)) {
        Some(RecipeHover::Slot { slot: 1, .. }) => {}
        other => panic!(
            "filled slot stays index 1, got {:?}",
            other.as_ref().map(hover_kind)
        ),
    }
    let result = slots.slot_pos(2).unwrap();
    match pages.hover_at(&layout, (result.0 + 4.0, top + result.1 + 4.0)) {
        Some(RecipeHover::Slot { slot: 2, .. }) => {}
        other => panic!(
            "result stays index 2, got {:?}",
            other.as_ref().map(hover_kind)
        ),
    }
    match hover_mid(&pages, &layout, wells.extra_input_pos(0), top) {
        RecipeHover::ExtraWell { slot: 3, .. } => {}
        other => panic!("extra input stays index 3, got {}", hover_kind(&other)),
    }
    match hover_mid(&pages, &layout, wells.extra_output_pos(0), top) {
        RecipeHover::ExtraWell { slot: 4, .. } => {}
        other => panic!("extra output stays index 4, got {}", hover_kind(&other)),
    }
    match hover_mid(&pages, &layout, wells.fluid_input_pos(0), top) {
        RecipeHover::FluidWell { slot: 5, .. } => {}
        other => panic!("fluid input follows at 5, got {}", hover_kind(&other)),
    }
    match hover_mid(&pages, &layout, wells.fluid_output_pos(0), top) {
        RecipeHover::FluidWell { slot: 6, .. } => {}
        other => panic!("fluid output follows at 6, got {}", hover_kind(&other)),
    }
}

/// The same fluid as input and output still gets two distinct appended indices.
#[test]
fn same_fluid_input_and_output_keep_distinct_indices() {
    resolve_panel_fluids();
    let shown = shown(
        BrowserLayout::Single,
        1,
        1,
        vec![Vec::new()],
        Vec::new(),
        vec![fluid(1000)],
        vec![fluid(1000)],
        Vec::new(),
        Vec::new(),
        String::new(),
        None,
    );
    assert_eq!(shown.fluid_input_slot(0), 1);
    assert_eq!(shown.fluid_output_slot(0), 2);
    let pages = pages_of(shown);
    let layout = test_layout(8, 220.0);
    let top = pages.cached(&layout).top;
    let wells = pages.recipes[0].well_layout(layout.width());
    match hover_mid(&pages, &layout, wells.fluid_input_pos(0), top) {
        RecipeHover::FluidWell { slot: 1, fluid, .. } => assert_eq!(fluid.amount, 1000),
        other => panic!("input index 1, got {}", hover_kind(&other)),
    }
    match hover_mid(&pages, &layout, wells.fluid_output_pos(0), top) {
        RecipeHover::FluidWell { slot: 2, fluid, .. } => assert_eq!(fluid.amount, 1000),
        other => panic!("output index 2, got {}", hover_kind(&other)),
    }
}

/// A key over a plain fluid well or a fluid-icon extra well is `KeyOverFluid`;
/// a key over an item stays `Key`; sprite and empty extra wells fire neither.
#[test]
fn keys_over_fluid_wells_fire_key_over_fluid() {
    resolve_panel_fluids();
    let (stone, stone_item) = stone_pair();
    let shown = shown(
        BrowserLayout::Single,
        1,
        1,
        vec![
            vec![(stone.clone(), stone_item)],
            vec![(stone.clone(), ItemStack::new("minecraft:stone", 1))],
        ],
        vec![None],
        vec![fluid(1000)],
        vec![lava(250)],
        vec![
            fluid_extra_well(500),
            sprite_well("energy", 0xFF00CCFF, 1000, "FE"),
            ExtraWell {
                icon: ExtraWellIcon::Item(None),
                amount: "1".into(),
                exact_amount: "1".into(),
                tooltip: Vec::new(),
                label: "1".into(),
            },
        ],
        Vec::new(),
        String::new(),
        None,
    );
    // slots+results = 2, extra inputs 3: fluid extra = 2, sprite = 3, empty = 4,
    // fluid input = 5, fluid output = 6.
    let pages = pages_of(shown);
    let layout = test_layout(8, 280.0);
    let top = pages.cached(&layout).top;
    let wells = pages.recipes[0].well_layout(layout.width());
    let slots = pages.recipes[0].slot_layout(layout.width());
    let key = "key.keyboard.r";
    // The fluid the input well was built with, as shown.
    let shown_fluid = pages.recipes[0]
        .resolved
        .borrow()
        .as_ref()
        .unwrap()
        .fluid_inputs[0]
        .stack
        .clone();
    // The production key dispatch (`native_panel_key`): the pointed item
    // first, the fluid well only when no item is pointed at.
    let key_event = |hover: RecipeHover| {
        panel_key_event(
            key,
            recipe_hover_stack(&hover).map(|(sent, _)| sent),
            || recipe_hover_fluid(&hover),
        )
    };

    let item_pos = slots.slot_pos(0).unwrap();
    match key_event(
        pages
            .hover_at(&layout, (item_pos.0 + 4.0, top + item_pos.1 + 4.0))
            .unwrap(),
    ) {
        Some(BrowserEvent::Key { key: k, stack }) => {
            assert_eq!(k, key);
            assert_eq!(stack, stone.clone());
        }
        other => panic!("item key stays Key, got {other:?}"),
    }

    match key_event(hover_mid(&pages, &layout, wells.fluid_input_pos(0), top)) {
        Some(BrowserEvent::KeyOverFluid {
            key: k,
            recipe: 0,
            slot: 5,
            fluid,
        }) => {
            assert_eq!(k, key);
            assert_eq!(fluid, shown_fluid.clone());
        }
        other => panic!("plain fluid input key, got {other:?}"),
    }
    match key_event(hover_mid(&pages, &layout, wells.fluid_output_pos(0), top)) {
        Some(BrowserEvent::KeyOverFluid {
            recipe: 0,
            slot: 6,
            fluid,
            ..
        }) => {
            assert_eq!(fluid.amount, 250);
        }
        other => panic!("plain fluid output key, got {other:?}"),
    }
    match key_event(hover_mid(&pages, &layout, wells.extra_input_pos(0), top)) {
        Some(BrowserEvent::KeyOverFluid {
            recipe: 0,
            slot: 2,
            fluid,
            ..
        }) => {
            assert_eq!(fluid.amount, 500);
        }
        other => panic!("fluid extra well key, got {other:?}"),
    }
    assert_eq!(
        key_event(hover_mid(&pages, &layout, wells.extra_input_pos(1), top)),
        None
    );
    assert_eq!(
        key_event(hover_mid(&pages, &layout, wells.extra_input_pos(2), top)),
        None
    );

    // An item pointed at wins outright: the fluid fallback is not consulted.
    assert_eq!(
        panel_key_event(key, Some(stone.clone()), || {
            panic!("fluid fallback consulted")
        }),
        Some(BrowserEvent::Key {
            key: key.to_owned(),
            stack: stone,
        })
    );
    // Outside the panel's area the fluid well is not looked for at all.
    assert_eq!(
        fluid_in_area((-1.0, 1.0), layout.area, || panic!("fluid consulted")),
        None
    );
    assert_eq!(
        fluid_in_area((1.0, 1.0), layout.area, || Some((
            0,
            5,
            shown_fluid.clone()
        ))),
        Some((0, 5, shown_fluid))
    );
}

fn hover_kind(hover: &RecipeHover) -> &'static str {
    match hover {
        RecipeHover::Slot { .. } => "Slot",
        RecipeHover::FluidWell { .. } => "FluidWell",
        RecipeHover::ExtraWell { .. } => "ExtraWell",
    }
}

/// `RecipePage::new` keeps a list past the old 256 cap, and the whole new cap.
#[test]
fn a_recipe_page_keeps_lists_past_the_old_cap_and_at_the_new_one() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    mod_api::__private::resolve_items(["minecraft:stone"]).unwrap();
    let page = RecipePage::new("Uses", Vec::new(), 0, vec![dummy_view(1); 257]).unwrap();
    assert_eq!(
        page.recipes.len(),
        257,
        "257 recipes must not be cut to the old 256 cap"
    );
    let page = RecipePage::new("Uses", Vec::new(), 0, vec![dummy_view(1); 4096]).unwrap();
    assert_eq!(
        page.recipes.len(),
        4096,
        "the new cap of 4096 recipes is kept in full"
    );
}

/// A list past the new recipe cap still truncates to exactly that cap.
#[test]
fn a_recipe_page_truncates_past_the_new_cap() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    mod_api::__private::resolve_items(["minecraft:stone"]).unwrap();
    let page = RecipePage::new("Uses", Vec::new(), 0, vec![dummy_view(1); 4097]).unwrap();
    assert_eq!(page.recipes.len(), 4096);
}

/// Paging a recipe list past 256 keeps the later pages' first indices, so
/// `PanelEvent::Page` reports an index past the old cap.
#[test]
fn paging_recipes_past_the_old_cap_reports_the_later_first_index() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    mod_api::__private::resolve_items(["minecraft:stone"]).unwrap();
    let page = RecipePage::new("Uses", Vec::new(), 0, vec![dummy_view(1); 300]).unwrap();
    assert_eq!(page.recipes.len(), 300);
    let items = horizon_client::items::Items::empty();
    let mut pages = Pages::new(&items, &page, None);
    // The layout leaves 48 pixels under the title, and each dummy recipe
    // is 24 tall (an 18-pixel slot plus the 6-pixel gap), so exactly two
    // sit on a page: page 129 is the first starting past the old 256 cap,
    // at recipe 258.
    let layout = test_layout(4, 90.0);
    // Pressing the forward arrow onto that page emits PanelEvent::Page
    // with its first recipe index, not the page number.
    pages.page = 128;
    let forward = layout.arrows()[1];
    let event = Game::page_press(
        &mut pages,
        &layout,
        (forward.0 + 1.0, forward.1 + 1.0),
        &items,
        &|id| id.to_owned(),
        &approx_width,
    )
    .expect("the forward arrow turns the page");
    assert_eq!(pages.page, 129);
    assert_eq!(event, BrowserEvent::Page(258));
    let cached = pages.cached(&layout);
    assert_eq!(
        cached.slices.last().map(|slice| slice.end),
        Some(300),
        "the last page still covers the recipes the old cap would have dropped"
    );
}

/// Pages resolve only the recipes on their current page slice, and only once.
#[test]
fn pages_resolve_only_the_current_page_slice() {
    init_recipe_panel();
    let mut recipe = dummy_view(0);
    recipe.slots = vec![vec![dummy_stack()]];
    let page = RecipePage::new("Lazy", Vec::new(), 0, vec![recipe; 4096]).unwrap();
    let mut items = horizon_client::items::Items::empty();
    std::sync::Arc::make_mut(&mut items.items).insert(
        std::sync::Arc::from("minecraft:stone"),
        horizon_client::items::ItemInfo {
            id: std::sync::Arc::from("minecraft:stone"),
            max_stack: 64,
            ..Default::default()
        },
    );
    let mut pages = Pages::new(&items, &page, None);
    assert_eq!(pages.resolved_count(), 0);
    let layout = test_layout(4, 90.0);
    let first = pages.cached(&layout).slices[0];
    assert!(
        pages.slot_now(first.start, 0).is_none(),
        "nothing resolved yet"
    );
    pages.resolve_shown(&layout, &items, &|id| id.to_owned(), &approx_width);
    assert_eq!(pages.resolved_count(), first.end - first.start);
    let (sent, stack) = pages.slot_now(first.start, 0).expect("stone resolves");
    assert_eq!(&*stack.item, "minecraft:stone");
    assert_eq!(sent, dummy_stack());
    match recipe_hover_click(
        RecipeHover::Slot {
            recipe: first.start,
            slot: 0,
            sent,
            stack,
        },
        false,
    ) {
        Some(BrowserEvent::SlotClicked {
            recipe,
            slot,
            stack: Some(clicked),
            right: false,
        }) => {
            assert_eq!(recipe as usize, first.start);
            assert_eq!(slot, 0);
            assert_eq!(clicked, dummy_stack());
        }
        _ => panic!("expected SlotClicked with the sent stack"),
    }
    let second = {
        let cached = pages.cached(&layout);
        assert!(cached.slices.len() > 1, "need a second page");
        cached.slices[1]
    };
    pages.page = 1;
    assert!(
        pages.slot_now(second.start, 0).is_none(),
        "second page still lazy"
    );
    pages.resolve_shown(&layout, &items, &|id| id.to_owned(), &approx_width);
    assert_eq!(
        pages.resolved_count(),
        (first.end - first.start) + (second.end - second.start)
    );
    let (sent, stack) = pages.slot_now(second.start, 0).expect("stone resolves");
    assert_eq!(&*stack.item, "minecraft:stone");
    match recipe_hover_click(
        RecipeHover::Slot {
            recipe: second.start,
            slot: 0,
            sent,
            stack,
        },
        true,
    ) {
        Some(BrowserEvent::SlotClicked {
            recipe,
            slot: 0,
            stack: Some(clicked),
            right: true,
        }) => {
            assert_eq!(recipe as usize, second.start);
            assert_eq!(clicked, dummy_stack());
        }
        _ => panic!("expected SlotClicked with the sent stack"),
    }
}

/// A tab refresh against a new item table keeps the resolved recipes.
#[test]
fn refreshing_tabs_keeps_resolved_recipes() {
    init_recipe_panel();
    let mut recipe = dummy_view(0);
    recipe.slots = vec![vec![dummy_stack()]];
    let page = RecipePage::new("Tabs", vec![dummy_stack()], 0, vec![recipe]).unwrap();
    let empty = horizon_client::items::Items::empty();
    let mut pages = Pages::new(&empty, &page, None);
    assert!(pages.tabs[0].1.is_none(), "no stone in the empty table");
    let layout = test_layout(4, 90.0);
    let mut items = horizon_client::items::Items::empty();
    std::sync::Arc::make_mut(&mut items.items).insert(
        std::sync::Arc::from("minecraft:stone"),
        horizon_client::items::ItemInfo {
            id: std::sync::Arc::from("minecraft:stone"),
            max_stack: 64,
            ..Default::default()
        },
    );
    pages.resolve_shown(&layout, &items, &|id| id.to_owned(), &approx_width);
    assert_eq!(pages.resolved_count(), 1);
    pages.refresh_tabs(&items);
    assert_eq!(pages.resolved_count(), 1, "resolved recipes survive");
    let tab = pages.tabs[0].1.as_ref().expect("tab icon resolves now");
    assert_eq!(&*tab.item, "minecraft:stone");
}

/// A late page counter fits between the arrows of a narrow panel: the full
/// `page/pages` gives way to the page alone, and to nothing when even that
/// is wider than the room the arrows leave.
#[test]
fn a_late_page_counter_fits_between_the_arrows() {
    // Four columns leave 48 GUI pixels between the 12-pixel arrows; the
    // default font draws `3276/3277` about 54 wide.
    assert_eq!(page_counter(3275, 3277, 48.0, approx_width), "3276");
    assert_eq!(page_counter(0, 3277, 48.0, approx_width), "1/3277");
    assert_eq!(page_counter(3275, 3277, 12.0, approx_width), "");
}

fn init_recipe_panel() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    mod_api::__private::resolve_items(["minecraft:stone"]).unwrap();
}

fn recipe_well(name: &str, unit: &str) -> mod_api::RecipeWell {
    mod_api::RecipeWell::new(
        mod_api::WellIcon::Sprite {
            name: name.into(),
            tint: 0xFF00CCFF,
        },
        1,
    )
    .with_unit(unit)
}

fn stack_with_components(bytes: usize) -> BrowserStack {
    let mut stack = dummy_stack();
    stack.components = "x".repeat(bytes);
    stack
}

#[test]
fn text_caps_cut_at_character_boundaries_and_keep_text_at_the_limit() {
    init_recipe_panel();
    let title_over = format!("{}é", "a".repeat(TITLE_BYTES - 1));
    let title_at = "a".repeat(TITLE_BYTES);
    let page = RecipePage::new(&title_over, Vec::new(), 0, vec![dummy_view(0)]).unwrap();
    assert_eq!(page.title, "a".repeat(TITLE_BYTES - 1));
    let page = RecipePage::new(&title_at, Vec::new(), 0, vec![dummy_view(0)]).unwrap();
    assert_eq!(page.title, title_at);

    let note_over = format!("{}é", "n".repeat(NOTE_BYTES - 1));
    let note_at = "n".repeat(NOTE_BYTES);
    let mut recipe = dummy_view(0);
    recipe.note = note_over;
    let page = RecipePage::new("T", Vec::new(), 0, vec![recipe]).unwrap();
    assert_eq!(page.recipes[0].note, "n".repeat(NOTE_BYTES - 1));
    let mut recipe = dummy_view(0);
    recipe.note = note_at.clone();
    let page = RecipePage::new("T", Vec::new(), 0, vec![recipe]).unwrap();
    assert_eq!(page.recipes[0].note, note_at);

    let unit_over = format!("{}é", "u".repeat(UNIT_BYTES - 1));
    let unit_at = "u".repeat(UNIT_BYTES);
    let mut recipe = dummy_view(0);
    recipe.extra_inputs = vec![recipe_well("s", &unit_over)];
    recipe.extra_outputs = vec![recipe_well("s", &unit_at)];
    let page = RecipePage::new("T", Vec::new(), 0, vec![recipe]).unwrap();
    assert_eq!(
        page.recipes[0].extra_inputs[0].unit,
        "u".repeat(UNIT_BYTES - 1)
    );
    assert_eq!(page.recipes[0].extra_outputs[0].unit, unit_at);
}

#[test]
fn sprite_names_over_the_limit_are_cleared_and_at_the_limit_kept() {
    init_recipe_panel();
    let over = "s".repeat(SPRITE_NAME_BYTES + 1);
    let at = "s".repeat(SPRITE_NAME_BYTES);
    let mut recipe = dummy_view(0);
    recipe.extra_inputs = vec![recipe_well(&over, "")];
    recipe.extra_outputs = vec![recipe_well(&at, "")];
    let page = RecipePage::new("T", Vec::new(), 0, vec![recipe]).unwrap();
    match &page.recipes[0].extra_inputs[0].icon {
        mod_api::WellIcon::Sprite { name, tint } => {
            assert!(name.is_empty());
            assert_eq!(name.capacity(), 0, "clearing must release the allocation");
            assert_eq!(*tint, 0xFF00CCFF);
        }
        _ => panic!("expected sprite icon"),
    }
    match &page.recipes[0].extra_outputs[0].icon {
        mod_api::WellIcon::Sprite { name, .. } => assert_eq!(name, &at),
        _ => panic!("expected sprite icon"),
    }
}

#[test]
fn tooltip_lines_are_capped_by_count_and_encoded_bytes() {
    init_recipe_panel();
    let many_lines: Vec<_> = (0..TOOLTIP_LINES + 1)
        .map(|i| mod_api::Text::literal(format!("line {i}").as_str()))
        .collect();
    let mut recipe = dummy_view(0);
    recipe.extra_inputs = vec![recipe_well("s", "").with_tooltip(many_lines)];
    let page = RecipePage::new("T", Vec::new(), 0, vec![recipe]).unwrap();
    assert_eq!(page.recipes[0].extra_inputs[0].tooltip.len(), TOOLTIP_LINES);

    let line = "a".repeat(1024);
    let big_lines: Vec<_> = (0..10)
        .map(|_| mod_api::Text::literal(line.as_str()))
        .collect();
    let mut recipe = dummy_view(0);
    recipe.extra_outputs = vec![recipe_well("s", "").with_tooltip(big_lines)];
    let page = RecipePage::new("T", Vec::new(), 0, vec![recipe]).unwrap();
    let tooltip = &page.recipes[0].extra_outputs[0].tooltip;
    assert_eq!(tooltip.len(), 7);
    for text in tooltip {
        assert_eq!(text, &mod_api::Text::literal(line.as_str()));
    }
}

#[test]
fn oversized_cycle_stacks_are_skipped_and_icon_components_cleared() {
    init_recipe_panel();
    let over = stack_with_components(STACK_COMPONENT_BYTES + 1);
    let at = stack_with_components(STACK_COMPONENT_BYTES);
    let mut recipe = dummy_view(1);
    recipe.slots = vec![
        vec![dummy_stack(), over.clone(), dummy_stack()],
        vec![at.clone()],
    ];
    recipe.results[0].stacks = vec![over.clone(), dummy_stack(), at.clone()];
    recipe.extra_inputs = vec![mod_api::RecipeWell::new(
        mod_api::WellIcon::Item(over.clone()),
        1,
    )];
    recipe.extra_outputs = vec![mod_api::RecipeWell::new(
        mod_api::WellIcon::Item(at.clone()),
        1,
    )];
    let tabs = vec![over, at];
    let page = RecipePage::new("T", tabs, 0, vec![recipe]).unwrap();
    assert_eq!(page.recipes[0].slots[0].len(), 2);
    assert_eq!(page.recipes[0].slots[1].len(), 1);
    assert_eq!(
        page.recipes[0].slots[1][0].components.len(),
        STACK_COMPONENT_BYTES
    );
    assert_eq!(page.recipes[0].results[0].stacks.len(), 2);
    assert_eq!(page.tabs.len(), 2);
    assert!(page.tabs[0].components.is_empty());
    assert_eq!(page.tabs[0].components.capacity(), 0);
    assert_eq!(page.tabs[1].components.len(), STACK_COMPONENT_BYTES);
    match &page.recipes[0].extra_inputs[0].icon {
        mod_api::WellIcon::Item(stack) => {
            assert!(stack.components.is_empty());
            assert_eq!(stack.components.capacity(), 0);
        }
        _ => panic!("expected item icon"),
    }
    match &page.recipes[0].extra_outputs[0].icon {
        mod_api::WellIcon::Item(stack) => {
            assert_eq!(stack.components.len(), STACK_COMPONENT_BYTES);
        }
        _ => panic!("expected item icon"),
    }
}

#[test]
fn page_stack_budget_keeps_first_stacks_and_drops_last_recipes_alternatives() {
    init_recipe_panel();
    let s = dummy_stack();
    let mut r0 = dummy_view(1);
    r0.slots = vec![
        vec![s.clone(), s.clone(), s.clone()],
        vec![s.clone(), s.clone()],
    ];
    r0.results[0].stacks = vec![s.clone(), s.clone()];
    let mut r1 = dummy_view(1);
    r1.slots = vec![vec![s.clone(), s.clone()], vec![s.clone(), s.clone()]];
    r1.results[0].stacks = vec![s.clone(), s.clone()];
    let mut recipes = vec![r0, r1];
    let mut tabs = Vec::new();
    apply_page_budgets(&mut recipes, &mut tabs, 8, PAGE_PAYLOAD_BYTES);
    assert_eq!(recipes[0].slots[0].len(), 3);
    assert_eq!(recipes[0].slots[1].len(), 1);
    assert_eq!(recipes[0].results[0].stacks.len(), 1);
    assert_eq!(recipes[1].slots[0].len(), 1);
    assert_eq!(recipes[1].slots[1].len(), 1);
    assert_eq!(recipes[1].results[0].stacks.len(), 1);
}

#[test]
fn page_payload_budget_drops_oversized_alternatives_and_later_tooltip_lines() {
    init_recipe_panel();
    let alt_fit = stack_with_components(200);
    let alt_big = stack_with_components(2000);
    let line_fit = "a".repeat(500);
    let line_later = "b".repeat(500);
    let mut recipe = dummy_view(0);
    recipe.slots = vec![vec![dummy_stack(), alt_fit.clone(), alt_big.clone()]];
    recipe.extra_inputs = vec![recipe_well("s", "").with_tooltip(vec![
        mod_api::Text::literal(line_fit.as_str()),
        mod_api::Text::literal(line_later.as_str()),
        mod_api::Text::literal("tail"),
    ])];
    let mut recipes = vec![recipe];
    let mut tabs = Vec::new();
    apply_page_budgets(&mut recipes, &mut tabs, 100, 1000);
    assert_eq!(recipes[0].slots[0].len(), 2);
    assert_eq!(recipes[0].slots[0][1].components.len(), 200);
    assert_eq!(recipes[0].extra_inputs[0].tooltip.len(), 1);
}

#[test]
fn page_payload_budget_cuts_later_first_stacks() {
    init_recipe_panel();
    let mut r0 = dummy_view(0);
    r0.slots = vec![vec![stack_with_components(600)]];
    let mut r1 = dummy_view(0);
    r1.slots = vec![vec![stack_with_components(600), dummy_stack()]];
    let mut recipes = vec![r0, r1];
    let mut tabs = Vec::new();
    apply_page_budgets(&mut recipes, &mut tabs, 100, 1000);
    assert_eq!(recipes[0].slots[0].len(), 1);
    // The second recipe's first stack does not fit the payload left, so its
    // slot cycles through the alternative that does.
    assert_eq!(recipes[1].slots[0].len(), 1);
    assert!(recipes[1].slots[0][0].components.is_empty());
}

/// A retained icon reserves its stack entry even when its components are
/// cleared, so an alternative cannot take its place in the budget.
#[test]
fn cleared_icons_still_reserve_a_stack_entry() {
    init_recipe_panel();
    let mut recipe = dummy_view(0);
    recipe.slots = vec![vec![dummy_stack(), dummy_stack()]];
    recipe.extra_inputs = vec![mod_api::RecipeWell::new(
        mod_api::WellIcon::Item(stack_with_components(500)),
        1,
    )];
    let mut recipes = vec![recipe];
    let mut tabs = vec![stack_with_components(500)];
    // Entries: first stack, tab icon, well icon. The payload fits none of
    // the icon components, and no entry is left for the alternative.
    apply_page_budgets(&mut recipes, &mut tabs, 3, 100);
    assert_eq!(
        recipes[0].slots[0].len(),
        1,
        "alternative has no entry left"
    );
    assert!(tabs[0].components.is_empty());
    assert_eq!(tabs[0].components.capacity(), 0);
    match &recipes[0].extra_inputs[0].icon {
        mod_api::WellIcon::Item(stack) => {
            assert!(stack.components.is_empty());
            assert_eq!(stack.components.capacity(), 0);
        }
        _ => panic!("expected item icon"),
    }
}

/// Filtering a cycle releases its backing store, not only its length.
#[test]
fn filtered_cycles_release_their_backing_store() {
    init_recipe_panel();
    let over = stack_with_components(STACK_COMPONENT_BYTES + 1);
    let mut cycle = vec![dummy_stack()];
    cycle.extend(vec![over; 200]);
    let mut recipe = dummy_view(0);
    recipe.slots = vec![cycle];
    let page = RecipePage::new("T", Vec::new(), 0, vec![recipe]).unwrap();
    assert_eq!(page.recipes[0].slots[0].len(), 1);
    assert!(
        page.recipes[0].slots[0].capacity() <= SLOT_STACKS,
        "capacity {} keeps discarded stacks",
        page.recipes[0].slots[0].capacity()
    );
    assert!(page.recipes.capacity() <= page.recipes.len().max(1));
}

/// The encoded bound charges fixed fields: a page-change click, style
/// scalars and a hover entity UUID all count beside the strings.
#[test]
fn encoded_bound_charges_fixed_fields() {
    init_recipe_panel();
    let mut style = mod_api::text::TextStyle::default();
    style.click = Some(mod_api::text::TextClick::ChangePage(1));
    let text = mod_api::Text::literal("a".repeat(8144)).with_style(style);
    assert!(
        text_encoded_bytes(&text, usize::MAX) >= 8196,
        "8144 chars plus a page change encodes past the tooltip cap"
    );
    let mut recipe = dummy_view(0);
    recipe.extra_inputs = vec![recipe_well("s", "").with_tooltip(vec![text])];
    let page = RecipePage::new("T", Vec::new(), 0, vec![recipe]).unwrap();
    assert!(page.recipes[0].extra_inputs[0].tooltip.is_empty());

    let plain = mod_api::Text::literal("x");
    let mut style = mod_api::text::TextStyle::default();
    style.shadow_color = Some(0xFF000000);
    style.bold = Some(true);
    style.hover = Some(mod_api::text::TextHover::Entity {
        kind: "minecraft:pig".into(),
        id: [1, 2],
        name: None,
    });
    let styled = mod_api::Text::literal("x").with_style(style);
    assert!(
        text_encoded_bytes(&styled, usize::MAX)
            >= text_encoded_bytes(&plain, usize::MAX) + 16 + "minecraft:pig".len(),
        "hover UUID and kind count beside the literal"
    );
}
