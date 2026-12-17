//! A mod's recipes shown in its item panel's place (`native_panel_recipes`,
//! or `browser.set-recipes` of a WebAssembly mod, docs/modding/src/how-to/content-mods.md), laid out by the game with its own slots, arrows and
//! buttons, paged to the panel's height, under a title and a back button.
//! The mod hears clicks on their slots, extra wells, action buttons, the back
//! button and page turns.
use super::{
    Game,
    native_hooks::{
        NativeRecipeLayout as BrowserLayout, NativeRecipeResult as BrowserResult,
        NativeRecipeView as BrowserRecipe, PanelEvent as BrowserEvent,
    },
    native_panel::{BrowserTooltip, Layout, Owner, browser_stack, inside},
};
use horizon_client::{
    hud::{HudBatch, rgba},
    items::ItemStack,
};
use mod_api::Stack as BrowserStack;
use std::{cell::RefCell, time::Instant};

const SLOT: f32 = 18.0;
/// The title row's height, and the gap under each recipe.
const TITLE: f32 = 18.0;
/// A tab's step: an 18 px slot and a gap.
const TAB: f32 = 20.0;
const GAP: f32 = 6.0;
/// A well's step along a row (its slot, and room for compact amount text under
/// it) and the row's height under the slot.
const FLUID_WELL: f32 = 44.0;
const FLUID_TEXT: f32 = 10.0;
/// Maximum display width for a well's under-slot amount text before compacting.
const WELL_TEXT_WIDTH: f32 = FLUID_WELL - 2.0;
/// The room a line of chances takes under the results, and the step between
/// results when one has a chance and the panel has room: the widest chance
/// text ("99.5%") is 26 px.
const CHANCE_TEXT: f32 = 9.0;
const CHANCE_STEP: f32 = 26.0;

/// Recipes a page may show, slots in one, stacks a slot cycles, and tabs.
const RECIPES: usize = 256;
const RECIPE_SLOTS: usize = 27;
const RESULTS: usize = 4;
const FLUIDS: usize = 8;
const EXTRA_WELLS: usize = mod_api::RecipeView::MAX_WELLS;
const SLOT_STACKS: usize = 64;
const TABS: usize = 16;

/// What the panel shows instead of its items: a title, tabs (`tab` the
/// selected one) and the recipes.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct RecipePage {
    pub(super) title: String,
    pub(super) tabs: Vec<BrowserStack>,
    pub(super) tab: u32,
    pub(super) recipes: Vec<BrowserRecipe>,
}
impl RecipePage {
    /// `native_panel_recipes`' page, cut as `set-recipes` cuts one; none
    /// without recipes (the items again).
    pub(super) fn new(
        title: &str,
        tabs: Vec<BrowserStack>,
        tab: u32,
        recipes: Vec<BrowserRecipe>,
    ) -> Option<Self> {
        let cycle = |mut list: Vec<BrowserStack>| {
            list.truncate(SLOT_STACKS);
            list
        };
        let recipes: Vec<BrowserRecipe> = recipes
            .into_iter()
            .take(RECIPES)
            .map(|r| BrowserRecipe {
                width: r.width.clamp(1, 3),
                height: r.height.clamp(1, 3),
                slots: r.slots.into_iter().take(RECIPE_SLOTS).map(cycle).collect(),
                results: r
                    .results
                    .into_iter()
                    .take(RESULTS)
                    .map(|BrowserResult { stacks, chance }| BrowserResult {
                        stacks: cycle(stacks),
                        chance: chance
                            .filter(|c| c.is_finite())
                            .map(|c| c.clamp(0.0, 100.0)),
                    })
                    .collect(),
                fluid_inputs: r.fluid_inputs.into_iter().take(FLUIDS).collect(),
                fluid_outputs: r.fluid_outputs.into_iter().take(FLUIDS).collect(),
                extra_inputs: r.extra_inputs.into_iter().take(EXTRA_WELLS).collect(),
                extra_outputs: r.extra_outputs.into_iter().take(EXTRA_WELLS).collect(),
                ..r
            })
            .collect();
        (!recipes.is_empty()).then(|| Self {
            title: title.to_owned(),
            tabs: tabs.into_iter().take(TABS).collect(),
            tab,
            recipes,
        })
    }
}

/// One recipe as the game draws it.
pub(super) struct Shown {
    layout: BrowserLayout,
    width: usize,
    height: usize,
    /// Each slot's stacks (the results last), as the mod sent them and as
    /// stacks; a stack the game doesn't have is left out of the cycle.
    slots: Vec<Vec<(BrowserStack, ItemStack)>>,
    /// Each result's chance as it is written under it ("25%"), in order; its
    /// length is the number of result slots at the end of `slots`.
    chances: Vec<Option<String>>,
    fluid_inputs: Vec<Well>,
    fluid_outputs: Vec<Well>,
    extra_inputs: Vec<ExtraWell>,
    extra_outputs: Vec<ExtraWell>,
    note: String,
    action: Option<bool>,
}

/// A single page of the recipe panel: either a range of recipes that fit
/// together, or a vertical slice (`offset`) of one tall recipe.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PageSlice {
    start: usize,
    end: usize,
    offset: f32,
    has_wells: bool,
}

type LayoutKey = [u32; 4];

fn layout_key(layout: &Layout) -> LayoutKey {
    [
        layout.grid.0.to_bits(),
        layout.grid.1.to_bits(),
        layout.width().to_bits(),
        layout.search[1].to_bits(),
    ]
}

/// Pagination, recipe heights, and viewport bounds cached per layout size.
struct CachedPages {
    key: LayoutKey,
    top: f32,
    bottom: f32,
    heights: Vec<f32>,
    slices: Vec<PageSlice>,
}

/// What the pointer is over inside the recipe viewport.
enum RecipeHover<'a> {
    Slot {
        recipe: usize,
        slot: usize,
        sent: BrowserStack,
        stack: ItemStack,
    },
    FluidWell {
        fluid: mod_api::FluidStack,
    },
    ExtraWell {
        recipe: usize,
        slot: usize,
        well: &'a ExtraWell,
    },
}

/// The recipes a panel shows, and its page.
pub(super) struct Pages {
    title: String,
    /// The tabs' icons and the selected one.
    tabs: Vec<(BrowserStack, Option<ItemStack>)>,
    tab: usize,
    recipes: Vec<Shown>,
    page: usize,
    since: Instant,
    cache: RefCell<Option<CachedPages>>,
}

impl Pages {
    pub(super) fn new(
        items: &horizon_client::items::Items,
        shown: &RecipePage,
        old: Option<Pages>,
        display_item: impl Fn(&str) -> String,
        measure_width: impl Fn(&str) -> f32,
    ) -> Self {
        let (title, list, tab) = (&shown.title, &shown.recipes, shown.tab as usize);
        let kept = old.filter(|o| o.title == *title && o.tab == tab);
        let cycle = |stacks: &[BrowserStack]| -> Vec<(BrowserStack, ItemStack)> {
            stacks
                .iter()
                .filter_map(|s| Some((s.clone(), browser_stack(items, s)?)))
                .collect()
        };
        let recipes = list
            .iter()
            .map(|r| {
                let mut slots: Vec<_> = r.slots.iter().map(|s| cycle(s)).collect();
                slots.extend(r.results.iter().map(|res| cycle(&res.stacks)));
                Shown {
                    layout: r.layout,
                    width: r.width as usize,
                    height: r.height as usize,
                    slots,
                    chances: r
                        .results
                        .iter()
                        .map(|res| res.chance.map(chance_text))
                        .collect(),
                    fluid_inputs: r.fluid_inputs.iter().map(Well::new).collect(),
                    fluid_outputs: r.fluid_outputs.iter().map(Well::new).collect(),
                    extra_inputs: r
                        .extra_inputs
                        .iter()
                        .map(|w| ExtraWell::new(items, w, &display_item, &measure_width))
                        .collect(),
                    extra_outputs: r
                        .extra_outputs
                        .iter()
                        .map(|w| ExtraWell::new(items, w, &display_item, &measure_width))
                        .collect(),
                    note: r.note.clone(),
                    action: r.action,
                }
            })
            .collect();
        Self {
            title: title.clone(),
            tabs: shown
                .tabs
                .iter()
                .map(|t| (t.clone(), browser_stack(items, t)))
                .collect(),
            tab,
            recipes,
            page: kept.as_ref().map_or(0, |o| o.page),
            since: kept.map_or_else(Instant::now, |o| o.since),
            cache: RefCell::new(None),
        }
    }

    fn cached(&self, layout: &Layout) -> std::cell::Ref<'_, CachedPages> {
        let key = layout_key(layout);
        let needs_rebuild = self
            .cache
            .borrow()
            .as_ref()
            .is_none_or(|cached| cached.key != key);
        if needs_rebuild {
            let top = recipes_top(self, layout);
            let bottom = layout.search[1] - 4.0;
            let room = (bottom - top).max(1.0);
            let width = layout.width();
            let heights: Vec<f32> = self.recipes.iter().map(|r| r.height(width)).collect();
            let mut slices = Vec::new();
            let mut page_start = 0usize;
            let mut used = 0.0f32;
            let mut page_wells = false;
            let row = SLOT + FLUID_TEXT;
            let step = if room >= row {
                (room - row).max(1.0)
            } else {
                SLOT.min(room)
            };
            for (i, (&h, r)) in heights.iter().zip(&self.recipes).enumerate() {
                let has_wells = r.has_wells();
                if h > room {
                    if used > 0.0 {
                        slices.push(PageSlice {
                            start: page_start,
                            end: i,
                            offset: 0.0,
                            has_wells: page_wells,
                        });
                        used = 0.0;
                        page_wells = false;
                    }
                    let max_offset = (h - room).max(0.0);
                    let mut offset = 0.0f32;
                    loop {
                        slices.push(PageSlice {
                            start: i,
                            end: i + 1,
                            offset,
                            has_wells,
                        });
                        if offset >= max_offset - 0.5 {
                            break;
                        }
                        let next = (offset + step).min(max_offset);
                        if next <= offset + 0.5 {
                            break;
                        }
                        offset = next;
                    }
                    page_start = i + 1;
                    continue;
                }
                if used > 0.0 && used + h > room {
                    slices.push(PageSlice {
                        start: page_start,
                        end: i,
                        offset: 0.0,
                        has_wells: page_wells,
                    });
                    page_start = i;
                    used = 0.0;
                    page_wells = false;
                }
                used += h;
                page_wells |= has_wells;
            }
            if page_start < self.recipes.len() {
                slices.push(PageSlice {
                    start: page_start,
                    end: self.recipes.len(),
                    offset: 0.0,
                    has_wells: page_wells,
                });
            }
            if slices.is_empty() {
                slices.push(PageSlice {
                    start: 0,
                    end: 0,
                    offset: 0.0,
                    has_wells: false,
                });
            }
            *self.cache.borrow_mut() = Some(CachedPages {
                key,
                top,
                bottom,
                heights,
                slices,
            });
        }
        std::cell::Ref::map(self.cache.borrow(), |opt| opt.as_ref().unwrap())
    }

    fn slot_now(&self, recipe: usize, slot: usize) -> Option<&(BrowserStack, ItemStack)> {
        let stacks = self.recipes.get(recipe)?.slots.get(slot)?;
        let n = self.since.elapsed().as_secs() as usize;
        stacks.get(n % stacks.len().max(1))
    }

    /// Hit-test slots, fluid wells, and extra wells inside the clipped recipe viewport.
    fn hover_at(&self, layout: &Layout, cursor: (f32, f32)) -> Option<RecipeHover<'_>> {
        let cached = self.cached(layout);
        if cursor.0 < layout.grid.0
            || cursor.0 >= layout.grid.0 + layout.width()
            || cursor.1 < cached.top
            || cursor.1 >= cached.bottom
        {
            return None;
        }
        let page = self.page.min(cached.slices.len() - 1);
        let slice = cached.slices[page];
        let x = layout.grid.0;
        let width = layout.width();
        let mut y = cached.top - slice.offset;
        for i in slice.start..slice.end {
            let r = &self.recipes[i];
            let h = cached.heights[i];
            if y + h >= cached.top && y < cached.bottom {
                let slots = r.slot_layout(width);
                for k in 0..r.slots.len() {
                    let Some((sx, sy)) = slots.slot_pos(k) else {
                        continue;
                    };
                    if inside(cursor, [x + sx, y + sy, SLOT, SLOT])
                        && let Some((sent, stack)) = self.slot_now(i, k).cloned()
                    {
                        return Some(RecipeHover::Slot {
                            recipe: i,
                            slot: k,
                            sent,
                            stack,
                        });
                    }
                }
                if slice.has_wells && r.has_wells() {
                    let wells = r.well_layout(width);
                    for (j, well) in r.fluid_inputs.iter().enumerate() {
                        let (sx, sy) = wells.fluid_input_pos(j);
                        if inside(cursor, [x + sx, y + sy, SLOT, SLOT]) {
                            return Some(RecipeHover::FluidWell {
                                fluid: well.stack.clone(),
                            });
                        }
                    }
                    for (j, well) in r.extra_inputs.iter().enumerate() {
                        let (sx, sy) = wells.extra_input_pos(j);
                        if inside(cursor, [x + sx, y + sy, SLOT, SLOT]) {
                            return Some(RecipeHover::ExtraWell {
                                recipe: i,
                                slot: r.slots.len() + j,
                                well,
                            });
                        }
                    }
                    for (j, well) in r.fluid_outputs.iter().enumerate() {
                        let (sx, sy) = wells.fluid_output_pos(j);
                        if inside(cursor, [x + sx, y + sy, SLOT, SLOT]) {
                            return Some(RecipeHover::FluidWell {
                                fluid: well.stack.clone(),
                            });
                        }
                    }
                    for (j, well) in r.extra_outputs.iter().enumerate() {
                        let (sx, sy) = wells.extra_output_pos(j);
                        if inside(cursor, [x + sx, y + sy, SLOT, SLOT]) {
                            return Some(RecipeHover::ExtraWell {
                                recipe: i,
                                slot: r.slots.len() + r.extra_inputs.len() + j,
                                well,
                            });
                        }
                    }
                }
            }
            y += h;
        }
        None
    }
}

/// Placement calculator for a recipe's input slots, result slots, arrow, and
/// action button without allocating per call.
#[derive(Clone, Copy, Debug)]
struct SlotLayout {
    layout: BrowserLayout,
    grid_w: usize,
    grid_h: usize,
    input_count: usize,
    result_count: usize,
    arrow: (f32, f32),
    first_result: (f32, f32),
    result_step: f32,
    result_columns: usize,
    chance_lines: f32,
    action: (f32, f32),
    block_height: f32,
}

impl SlotLayout {
    fn input_pos(&self, i: usize) -> Option<(f32, f32)> {
        if i >= self.input_count {
            return None;
        }
        match self.layout {
            BrowserLayout::Grid => (i < self.grid_w * self.grid_h).then(|| {
                (
                    (i % self.grid_w) as f32 * SLOT,
                    (i / self.grid_w) as f32 * SLOT,
                )
            }),
            BrowserLayout::Cooking | BrowserLayout::Single => (i == 0).then_some((0.0, 0.0)),
            BrowserLayout::Smithing => (i < 3).then_some((i as f32 * SLOT, 0.0)),
            BrowserLayout::Brewing => (i < 2).then_some((i as f32 * SLOT, 0.0)),
        }
    }

    fn result_pos(&self, j: usize) -> (f32, f32) {
        (
            self.first_result.0 + (j % self.result_columns) as f32 * self.result_step,
            self.first_result.1
                + (j / self.result_columns) as f32 * (SLOT + self.chance_lines * CHANCE_TEXT),
        )
    }

    fn slot_pos(&self, k: usize) -> Option<(f32, f32)> {
        if k < self.input_count {
            self.input_pos(k)
        } else if k < self.input_count + self.result_count {
            Some(self.result_pos(k - self.input_count))
        } else {
            None
        }
    }
}

/// Placement calculator for fluid wells and generic extra wells without
/// allocating per call. Extra wells flow seamlessly after fluid wells on each
/// side (inputs before outputs).
#[derive(Clone, Copy, Debug)]
struct WellLayout {
    per_row: usize,
    inputs_top: f32,
    outputs_top: f32,
    fluid_inputs_len: usize,
    fluid_outputs_len: usize,
    used_height: f32,
}

impl WellLayout {
    fn flow_pos(&self, top: f32, index: usize) -> (f32, f32) {
        (
            (index % self.per_row) as f32 * FLUID_WELL,
            top + (index / self.per_row) as f32 * (SLOT + FLUID_TEXT),
        )
    }

    fn fluid_input_pos(&self, i: usize) -> (f32, f32) {
        self.flow_pos(self.inputs_top, i)
    }

    fn extra_input_pos(&self, i: usize) -> (f32, f32) {
        self.flow_pos(self.inputs_top, self.fluid_inputs_len + i)
    }

    fn fluid_output_pos(&self, i: usize) -> (f32, f32) {
        self.flow_pos(self.outputs_top, i)
    }

    fn extra_output_pos(&self, i: usize) -> (f32, f32) {
        self.flow_pos(self.outputs_top, self.fluid_outputs_len + i)
    }
}

impl Shown {
    fn has_wells(&self) -> bool {
        !self.fluid_inputs.is_empty()
            || !self.fluid_outputs.is_empty()
            || !self.extra_inputs.is_empty()
            || !self.extra_outputs.is_empty()
    }

    /// The inputs' block size and grid dimensions.
    fn input_block_size(&self) -> ((f32, f32), usize, usize) {
        let inputs = self.slots.len() - self.chances.len();
        match self.layout {
            BrowserLayout::Grid => {
                // Slots past the grid continue in rows under it.
                let w = self.width.max(1);
                let h = self.height.max(1).max(inputs.div_ceil(w));
                ((w as f32 * SLOT, h as f32 * SLOT), w, h)
            }
            // The input over the flame.
            BrowserLayout::Cooking => ((SLOT, 2.0 * SLOT), 1, 1),
            BrowserLayout::Single => ((SLOT, SLOT), 1, 1),
            BrowserLayout::Smithing => ((3.0 * SLOT, SLOT), 3, 1),
            BrowserLayout::Brewing => ((2.0 * SLOT, SLOT), 2, 1),
        }
    }

    /// The step between results and the lines of chances under them, `room`
    /// wide: with a chance they step wide enough for its text when that fits,
    /// else slot to slot with every other chance a line lower, so two never
    /// touch.
    fn result_step(&self, room: f32) -> (f32, f32) {
        let n = self.chances.len();
        if !self.chances.iter().any(Option::is_some) {
            return (SLOT, 0.0);
        }
        let first = self.input_block_size().0.0 + 32.0;
        if first + n.saturating_sub(1) as f32 * CHANCE_STEP + SLOT <= room {
            (CHANCE_STEP, 1.0)
        } else {
            (SLOT, if n > 1 { 2.0 } else { 1.0 })
        }
    }

    fn slot_layout(&self, room: f32) -> SlotLayout {
        let ((w, h), grid_w, grid_h) = self.input_block_size();
        let input_count = self.slots.len() - self.chances.len();
        let result_count = self.chances.len();
        // A narrow panel may not fit even one result beside the inputs. In
        // that case start the arrow and results on a new line below them.
        let below = w + 32.0 + SLOT > room;
        let (first_result, arrow) = if room < 32.0 + SLOT {
            ((room - SLOT, h + 20.0), (0.0, h + 2.0))
        } else if below {
            ((32.0, h + 2.0), (4.0, h + 3.0))
        } else {
            let y = ((h - SLOT) / 2.0).floor();
            ((w + 32.0, y), (w + 4.0, y + 1.0))
        };
        let (result_step, chance_lines) = self.result_step(room);
        let result_columns = 1 + ((room - first_result.0 - SLOT) / result_step).floor() as usize;
        let last = result_count.saturating_sub(1);
        let last_result = (
            first_result.0 + (last % result_columns) as f32 * result_step,
            first_result.1 + (last / result_columns) as f32 * (SLOT + chance_lines * CHANCE_TEXT),
        );
        let action = if result_count <= result_columns && last_result.0 + SLOT + 16.0 <= room {
            (last_result.0 + SLOT + 4.0, first_result.1 + 3.0)
        } else {
            // Under the result, past the lines its chance is written on.
            (
                last_result.0 + 3.0,
                last_result.1 + SLOT + chance_lines * CHANCE_TEXT + 2.0,
            )
        };
        let block_h = h.max(last_result.1 + SLOT + chance_lines * CHANCE_TEXT);
        let block_height = match self.action {
            Some(_) => block_h.max(action.1 + 12.0),
            None => block_h,
        };
        SlotLayout {
            layout: self.layout,
            grid_w,
            grid_h,
            input_count,
            result_count,
            arrow,
            first_result,
            result_step,
            result_columns,
            chance_lines,
            action,
            block_height,
        }
    }

    fn well_layout(&self, room: f32) -> WellLayout {
        let block = self.slot_layout(room).block_height;
        let per_row = ((room / FLUID_WELL).floor() as usize).max(1);
        let inputs_top = block + 2.0;
        let total_inputs = self.fluid_inputs.len() + self.extra_inputs.len();
        let total_outputs = self.fluid_outputs.len() + self.extra_outputs.len();
        let outputs_top = inputs_top + total_inputs.div_ceil(per_row) as f32 * (SLOT + FLUID_TEXT);
        let end = outputs_top + total_outputs.div_ceil(per_row) as f32 * (SLOT + FLUID_TEXT);
        let used_height = if total_inputs == 0 && total_outputs == 0 {
            0.0
        } else {
            end - block
        };
        WellLayout {
            per_row,
            inputs_top,
            outputs_top,
            fluid_inputs_len: self.fluid_inputs.len(),
            fluid_outputs_len: self.fluid_outputs.len(),
            used_height,
        }
    }

    fn height(&self, room: f32) -> f32 {
        let note = if self.note.is_empty() { 0.0 } else { 11.0 };
        self.slot_layout(room).block_height + self.well_layout(room).used_height + note + GAP
    }
}

#[path = "native_panel_recipes/wells.rs"]
mod wells;
pub(in crate::game) use wells::fluid_tint;
use wells::{ExtraWell, ExtraWellIcon, Well};

#[cfg(test)]
#[path = "native_panel_recipes/tests.rs"]
mod tests;

/// A chance as the panel writes it: a whole percent as "25%", else "12.5%".
fn chance_text(chance: f32) -> String {
    if (chance - chance.round()).abs() < 0.05 {
        format!("{}%", chance.round() as u32)
    } else {
        format!("{chance:.1}%")
    }
}

/// The tabs' places, in rows under the title row.
fn tab_places(pages: &Pages, layout: &Layout) -> Vec<(f32, f32)> {
    let per_row = ((layout.width() / TAB).floor() as usize).max(1);
    (0..pages.tabs.len())
        .map(|i| {
            (
                layout.grid.0 + (i % per_row) as f32 * TAB,
                layout.grid.1 + TITLE + 3.0 + (i / per_row) as f32 * TAB,
            )
        })
        .collect()
}
/// Where the recipes start: under the title row and the tabs.
fn recipes_top(pages: &Pages, layout: &Layout) -> f32 {
    let tabs = tab_places(pages, layout);
    tabs.last()
        .map_or(layout.grid.1 + TITLE, |&(_, y)| y + TAB + 3.0)
}

impl Game<'_> {
    fn back_button(&self, layout: &Layout) -> ([f32; 4], String) {
        let label = self.translate_with_fallback("gui.back", "Back");
        let w = HudBatch::text_width(&self.gui.atlas, &label) + 8.0;
        ([layout.grid.0, layout.grid.1, w, 14.0], label)
    }
    /// The tab under the pointer: its index and icon.
    pub(super) fn recipe_tab_hovered(
        &self,
        layout: &Layout,
    ) -> Option<(usize, BrowserStack, ItemStack)> {
        let pages = self.panel.recipes.as_ref()?;
        let places = tab_places(pages, layout);
        places.iter().enumerate().find_map(|(i, &(x, y))| {
            if !inside(self.cursor.input(), [x, y, SLOT, SLOT]) {
                return None;
            }
            let (sent, stack) = pages.tabs.get(i)?;
            Some((i, sent.clone(), stack.clone()?))
        })
    }
    /// The item stack under the pointer on the recipe panel (slot or resolved
    /// `WellIcon::Item` extra well), for `PanelEvent::Key`.
    pub(super) fn recipe_pointed_stack(
        &self,
        layout: &Layout,
    ) -> Option<(BrowserStack, ItemStack)> {
        let pages = self.panel.recipes.as_ref()?;
        match pages.hover_at(layout, self.cursor.input())? {
            RecipeHover::Slot { sent, stack, .. } => Some((sent, stack)),
            RecipeHover::ExtraWell { well, .. } => well.pointed_stack(),
            RecipeHover::FluidWell { .. } => None,
        }
    }
    /// The tooltip for whatever the pointer is hovering on the recipe panel.
    pub(super) fn recipe_panel_tooltip(&self, layout: &Layout) -> Option<BrowserTooltip> {
        if let Some((_, _, stack)) = self.recipe_tab_hovered(layout) {
            return Some(BrowserTooltip::Stack(stack));
        }
        let pages = self.panel.recipes.as_ref()?;
        match pages.hover_at(layout, self.cursor.pixel())? {
            RecipeHover::Slot { stack, .. } => Some(BrowserTooltip::Stack(stack)),
            RecipeHover::FluidWell { fluid } => Some(BrowserTooltip::Fluid(fluid)),
            RecipeHover::ExtraWell { well, .. } => well.tooltip_value(),
        }
    }

    /// Draws the title row, the page's recipes and the page arrows.
    pub(super) fn draw_browser_recipes(&mut self, batch: &mut HudBatch, layout: &Layout) {
        let Some(pages) = &self.panel.recipes else {
            return;
        };
        let cursor = self.cursor.pixel();
        let (title, pages_n, page, slice, view_top, view_bottom, shown_recipes) = {
            let cached = pages.cached(layout);
            let pages_n = cached.slices.len();
            let page = pages.page.min(pages_n - 1);
            let slice = cached.slices[page];
            let mut y = cached.top - slice.offset;
            let mut shown = Vec::with_capacity(slice.end.saturating_sub(slice.start));
            for i in slice.start..slice.end {
                shown.push((i, (layout.grid.0, y)));
                y += cached.heights[i];
            }
            (
                pages.title.clone(),
                pages_n,
                page,
                slice,
                cached.top,
                cached.bottom,
                shown,
            )
        };
        let (back, label) = self.back_button(layout);
        let atlas = &self.gui.atlas;
        let hover = inside(cursor, back);
        horizon_client::widgets::declare_action(horizon_client::widgets::Action::Back, back, true);
        let sprite = if hover {
            "gui/sprites/widget/button_highlighted"
        } else {
            "gui/sprites/widget/button"
        };
        horizon_client::ui::nine_slice(
            batch,
            atlas,
            sprite,
            back[0],
            back[1],
            back[2],
            back[3],
            u32::MAX,
        );
        batch.text(atlas, &label, back[0] + 4.0, back[1] + 3.0, u32::MAX, true);
        horizon_client::widgets::record(&label, back, true);
        let room = layout.width() - back[2] - 4.0;
        // Cut to the panel with vanilla's ellipsis (CommonComponents.ELLIPSIS).
        let shown = if atlas.font.fit(&title, room) >= title.chars().count() {
            title
        } else {
            let fit = atlas.font.fit(&title, room - atlas.font.width("..."));
            let kept: String = title.chars().take(fit).collect();
            format!("{}...", kept.trim_end())
        };
        batch.text(
            atlas,
            &shown,
            back[0] + back[2] + 4.0,
            back[1] + 3.0,
            u32::MAX,
            true,
        );
        self.draw_recipe_tabs(batch, layout);
        if pages_n > 1 {
            let labels = [
                self.translate_with_fallback("gui.recipebook.previous_page", "Previous Page"),
                self.translate_with_fallback("gui.recipebook.next_page", "Next Page"),
            ];
            let visible = [page > 0, page + 1 < pages_n];
            let atlas = &self.gui.atlas;
            for (((x, y), name), (label, visible)) in layout
                .arrows()
                .into_iter()
                .zip(["page_backward", "page_forward"])
                .zip(labels.iter().zip(visible))
            {
                if !visible {
                    continue;
                }
                let suffix = if inside(cursor, [x, y, 12.0, 17.0]) {
                    "_highlighted"
                } else {
                    ""
                };
                batch.sprite(
                    atlas,
                    &format!("gui/sprites/recipe_book/{name}{suffix}"),
                    x,
                    y,
                );
                horizon_client::widgets::record(label, [x, y, 12.0, 17.0], true);
            }
            let text = format!("{}/{pages_n}", page + 1);
            let w = HudBatch::text_width(atlas, &text);
            let x = (layout.grid.0 + (layout.width() - w) / 2.0).floor();
            batch.text(atlas, &text, x, layout.arrows_y + 5.0, u32::MAX, true);
        }
        let cursor_in_viewport = cursor.0 >= layout.grid.0
            && cursor.0 < layout.grid.0 + layout.width()
            && cursor.1 >= view_top
            && cursor.1 < view_bottom;
        let clip_start = batch.vertices.len();
        let widget_mark = horizon_client::widgets::frame_mark();
        let _ = slice;
        for (i, (x, y)) in shown_recipes {
            let Some(r) = self.panel.recipes.as_ref().map(|p| &p.recipes[i]) else {
                break;
            };
            let slots = r.slot_layout(layout.width());
            let wells = r.well_layout(layout.width());
            let h = slots.block_height;
            let (cooking, button) = (r.layout == BrowserLayout::Cooking, r.action);
            let inputs = slots.input_count;
            let staggered = slots.chance_lines > 1.0;
            let atlas = &self.gui.atlas;
            for k in 0..r.slots.len() {
                if let Some((sx, sy)) = slots.slot_pos(k) {
                    batch.sprite(atlas, "gui/sprites/container/slot", x + sx, y + sy);
                }
            }
            if cooking {
                batch.sprite(
                    atlas,
                    "gui/sprites/container/furnace/lit_progress",
                    x + 2.0,
                    y + SLOT + 2.0,
                );
            }
            batch.sprite(
                atlas,
                "gui/sprites/container/furnace/burn_progress",
                x + slots.arrow.0,
                y + slots.arrow.1,
            );
            if self.screen != super::Screen::Creative
                && let Some(enabled) = button
            {
                let rect = [x + slots.action.0, y + slots.action.1, 12.0, 12.0];
                let sprite = match (enabled, cursor_in_viewport && inside(cursor, rect)) {
                    (false, _) => "gui/sprites/widget/button_disabled",
                    (true, true) => "gui/sprites/widget/button_highlighted",
                    (true, false) => "gui/sprites/widget/button",
                };
                horizon_client::ui::nine_slice(
                    batch,
                    atlas,
                    sprite,
                    rect[0],
                    rect[1],
                    12.0,
                    12.0,
                    u32::MAX,
                );
                let color = if enabled {
                    u32::MAX
                } else {
                    rgba(160, 160, 160, 255)
                };
                batch.text(atlas, "+", rect[0] + 3.0, rect[1] + 2.0, color, true);
                horizon_client::widgets::record(&format!("+ {i}"), rect, enabled);
            }
            if !r.note.is_empty() {
                batch.text(
                    atlas,
                    &r.note,
                    x,
                    y + h + wells.used_height + 2.0,
                    rgba(224, 224, 224, 255),
                    true,
                );
            }
            for k in 0..r.slots.len() {
                let Some((sx, sy)) = slots.slot_pos(k) else {
                    continue;
                };
                let Some((_, stack)) = self
                    .panel
                    .recipes
                    .as_ref()
                    .and_then(|p| p.slot_now(i, k).cloned())
                else {
                    continue;
                };
                self.draw_item(batch, &stack, x + sx + 1.0, y + sy + 1.0);
                let chance = k.checked_sub(inputs).and_then(|j| r.chances[j].as_deref());
                if let Some(text) = chance {
                    let atlas = &self.gui.atlas;
                    let w = HudBatch::text_width(atlas, text);
                    let line = if staggered && (k - inputs) % 2 == 1 {
                        CHANCE_TEXT
                    } else {
                        0.0
                    };
                    let at = (
                        x + (sx + ((SLOT - w) / 2.0).floor()).min(layout.width() - w),
                        y + sy + SLOT + 1.0 + line,
                    );
                    batch.text(atlas, text, at.0, at.1, rgba(255, 255, 85, 255), true);
                }
                if cursor_in_viewport && inside(cursor, [x + sx, y + sy, SLOT, SLOT]) {
                    batch.fill(
                        &self.gui.atlas,
                        x + sx + 1.0,
                        y + sy + 1.0,
                        16.0,
                        16.0,
                        rgba(255, 255, 255, 128),
                    );
                }
                let name = self.pack.names.display_item(&stack.item);
                horizon_client::widgets::record_as(
                    &format!("{name} {i}:{k}"),
                    [x + sx + 1.0, y + sy + 1.0, 16.0, 16.0],
                    true,
                    horizon_client::widgets::Kind::Button,
                );
            }
            let fluid_inputs_n = r.fluid_inputs.len();
            let extra_inputs_n = r.extra_inputs.len();
            let fluid_outputs_n = r.fluid_outputs.len();
            let extra_outputs_n = r.extra_outputs.len();
            let slots_n = r.slots.len();
            for j in 0..fluid_inputs_n {
                let (sx, sy) = wells.fluid_input_pos(j);
                if let Some(well) = self
                    .panel
                    .recipes
                    .as_ref()
                    .and_then(|p| p.recipes[i].fluid_inputs.get(j))
                {
                    self.draw_fluid_well(batch, well, x + sx, y + sy);
                }
            }
            for j in 0..extra_inputs_n {
                let (sx, sy) = wells.extra_input_pos(j);
                let Some(well) = self
                    .panel
                    .recipes
                    .as_ref()
                    .and_then(|p| p.recipes[i].extra_inputs.get(j).cloned())
                else {
                    continue;
                };
                self.draw_extra_well(
                    batch,
                    &well,
                    (x + sx, y + sy),
                    (i, slots_n + j),
                    cursor_in_viewport.then_some(cursor),
                );
            }
            for j in 0..fluid_outputs_n {
                let (sx, sy) = wells.fluid_output_pos(j);
                if let Some(well) = self
                    .panel
                    .recipes
                    .as_ref()
                    .and_then(|p| p.recipes[i].fluid_outputs.get(j))
                {
                    self.draw_fluid_well(batch, well, x + sx, y + sy);
                }
            }
            for j in 0..extra_outputs_n {
                let (sx, sy) = wells.extra_output_pos(j);
                let Some(well) = self
                    .panel
                    .recipes
                    .as_ref()
                    .and_then(|p| p.recipes[i].extra_outputs.get(j).cloned())
                else {
                    continue;
                };
                self.draw_extra_well(
                    batch,
                    &well,
                    (x + sx, y + sy),
                    (i, slots_n + extra_inputs_n + j),
                    cursor_in_viewport.then_some(cursor),
                );
            }
        }
        batch.clip_since(
            clip_start,
            layout.grid.0,
            view_top,
            layout.grid.0 + layout.width(),
            view_bottom,
        );
        horizon_client::widgets::clip_frame(widget_mark, view_top, view_bottom);
        if let Some((key, fallback)) = self.panel.transfer_warning {
            let warning = horizon_client::lang::get_or(key, fallback);
            let lines = [(
                horizon_client::text::Text::literal(warning.clone()).resolve_legacy(),
                rgba(255, 100, 100, 255),
            )];
            let (x, y, w, h) = Self::tooltip_geometry(
                &self.gui.atlas,
                &lines,
                cursor,
                (batch.width, batch.height),
                [0.0; 2],
            );
            horizon_client::widgets::record(&warning, [x, y, w, h], false);
            self.draw_tooltip_lines(batch, &lines, cursor.0, cursor.1);
        }
    }

    fn draw_sprite_or_tint(
        &self,
        batch: &mut HudBatch,
        sprite: Option<&str>,
        tint: u32,
        dst: [f32; 4],
    ) {
        let atlas = &self.gui.atlas;
        let found = sprite.and_then(|s| self.gui_sprite_pixels(s).map(|size| (s, size)));
        match found {
            Some((name, size)) => {
                self.native_sprite(batch, name, [0.0, 0.0, size[0], size[1]], dst, Some(tint));
            }
            None => {
                let [a, r, g, b] = tint.to_be_bytes();
                batch.fill(atlas, dst[0], dst[1], dst[2], dst[3], rgba(r, g, b, a));
            }
        }
    }

    /// A fluid's well, no clicks: its slot, the sprite or colour in it and
    /// its amount under it.
    fn draw_fluid_well(&self, batch: &mut HudBatch, well: &Well, x: f32, y: f32) {
        let atlas = &self.gui.atlas;
        batch.sprite(atlas, "gui/sprites/container/slot", x, y);
        self.draw_sprite_or_tint(
            batch,
            well.sprite.as_deref(),
            well.tint,
            [x + 1.0, y + 1.0, 16.0, 16.0],
        );
        batch.text(
            atlas,
            &well.amount,
            x,
            y + SLOT + 1.0,
            rgba(224, 224, 224, 255),
            true,
        );
        horizon_client::widgets::record_as(
            &well.label,
            [x, y, FLUID_WELL, SLOT + FLUID_TEXT],
            false,
            horizon_client::widgets::Kind::Button,
        );
    }

    /// A generic extra well: its slot, icon (item, fluid, or sprite/tint),
    /// compact amount text under it, hover highlight, and clickable widget.
    fn draw_extra_well(
        &mut self,
        batch: &mut HudBatch,
        well: &ExtraWell,
        (x, y): (f32, f32),
        (recipe, slot_index): (usize, usize),
        cursor: Option<(f32, f32)>,
    ) {
        batch.sprite(&self.gui.atlas, "gui/sprites/container/slot", x, y);
        let dst = [x + 1.0, y + 1.0, 16.0, 16.0];
        match &well.icon {
            ExtraWellIcon::Item(Some((_, stack))) => {
                self.draw_item(batch, stack, dst[0], dst[1]);
            }
            ExtraWellIcon::Item(None) => {}
            ExtraWellIcon::Fluid { sprite, tint, .. } => {
                self.draw_sprite_or_tint(batch, sprite.as_deref(), *tint, dst);
            }
            ExtraWellIcon::Sprite { name, tint } => {
                self.draw_sprite_or_tint(batch, Some(name.as_str()), *tint, dst);
            }
        }
        if !well.amount.is_empty() {
            batch.text(
                &self.gui.atlas,
                &well.amount,
                x,
                y + SLOT + 1.0,
                rgba(224, 224, 224, 255),
                true,
            );
        }
        let clickable = well.clickable();
        if clickable && cursor.is_some_and(|c| inside(c, [x, y, SLOT, SLOT])) {
            batch.fill(
                &self.gui.atlas,
                dst[0],
                dst[1],
                dst[2],
                dst[3],
                rgba(255, 255, 255, 128),
            );
        }
        let label = if well.label.is_empty() {
            format!("{recipe}:{slot_index}")
        } else {
            format!("{} {recipe}:{slot_index}", well.label)
        };
        horizon_client::widgets::record_as(
            &label,
            dst,
            clickable,
            horizon_client::widgets::Kind::Button,
        );
    }

    /// The tabs, on slots; the selected one framed.
    fn draw_recipe_tabs(&mut self, batch: &mut HudBatch, layout: &Layout) {
        let Some(pages) = &self.panel.recipes else {
            return;
        };
        let places = tab_places(pages, layout);
        let tabs: Vec<Option<ItemStack>> = pages.tabs.iter().map(|t| t.1.clone()).collect();
        let selected = pages.tab;
        for (i, (&(x, y), stack)) in places.iter().zip(tabs).enumerate() {
            let atlas = &self.gui.atlas;
            batch.sprite(atlas, "gui/sprites/container/slot", x, y);
            let Some(stack) = stack else {
                continue;
            };
            self.draw_item(batch, &stack, x + 1.0, y + 1.0);
            // The selected tab: a white frame around its slot.
            if i == selected {
                let white = rgba(255, 255, 255, 255);
                let atlas = &self.gui.atlas;
                batch.fill(atlas, x - 1.0, y - 1.0, SLOT + 2.0, 1.0, white);
                batch.fill(atlas, x - 1.0, y + SLOT, SLOT + 2.0, 1.0, white);
                batch.fill(atlas, x - 1.0, y, 1.0, SLOT, white);
                batch.fill(atlas, x + SLOT, y, 1.0, SLOT, white);
            }
            if inside(self.cursor.pixel(), [x, y, SLOT, SLOT]) {
                batch.fill(
                    &self.gui.atlas,
                    x + 1.0,
                    y + 1.0,
                    16.0,
                    16.0,
                    rgba(255, 255, 255, 128),
                );
            }
            let name = self.pack.names.display_item(&stack.item);
            let rect = [x + 1.0, y + 1.0, 16.0, 16.0];
            let kind = horizon_client::widgets::Kind::Tab(i == selected);
            horizon_client::widgets::record_as(&format!("{name} tab"), rect, true, kind);
            // The kind reaches the bumpers only as a target (`key_focus::drawn_targets`).
            horizon_client::widgets::target_as(rect, kind);
        }
    }

    /// A press on the recipes: true when it hit one of their parts.
    pub(super) fn browser_recipes_press(
        &mut self,
        layout: &Layout,
        owner: &Owner,
        right: bool,
    ) -> bool {
        let Some(pages) = &self.panel.recipes else {
            return false;
        };
        let cursor = self.cursor.input();
        let (pages_n, page, turn_target) = {
            let cached = pages.cached(layout);
            let pages_n = cached.slices.len();
            let page = pages.page.min(pages_n - 1);
            let [back_arrow, forward] = layout.arrows();
            let turn = if page > 0 && inside(cursor, [back_arrow.0, back_arrow.1, 12.0, 17.0]) {
                Some((page - 1, cached.slices[page - 1].start as u32))
            } else if page + 1 < pages_n && inside(cursor, [forward.0, forward.1, 12.0, 17.0]) {
                Some((page + 1, cached.slices[page + 1].start as u32))
            } else {
                None
            };
            (pages_n, page, turn)
        };
        let _ = (pages_n, page);
        if let Some((to, first_recipe)) = turn_target {
            if let Some(p) = self.panel.recipes.as_mut() {
                p.page = to;
            }
            self.audio
                .play("minecraft:ui.button.click", None, 0.25, 1.0);
            self.panel_event(owner, BrowserEvent::Page(first_recipe));
            return true;
        }
        if let Some((tab, _, _)) = self.recipe_tab_hovered(layout) {
            self.audio
                .play("minecraft:ui.button.click", None, 0.25, 1.0);
            self.panel_event(owner, BrowserEvent::Tab(tab as u32));
            return true;
        }
        if inside(cursor, self.back_button(layout).0) {
            self.audio
                .play("minecraft:ui.button.click", None, 0.25, 1.0);
            self.panel_event(owner, BrowserEvent::Back);
            return true;
        }
        let slot_click =
            self.panel
                .recipes
                .as_ref()
                .and_then(|pages| match pages.hover_at(layout, cursor)? {
                    RecipeHover::Slot {
                        recipe, slot, sent, ..
                    } => Some(BrowserEvent::SlotClicked {
                        recipe: recipe as u32,
                        slot: slot as u32,
                        stack: Some(sent),
                        right,
                    }),
                    RecipeHover::ExtraWell { recipe, slot, well } if well.clickable() => {
                        Some(BrowserEvent::SlotClicked {
                            recipe: recipe as u32,
                            slot: slot as u32,
                            stack: well.click_stack(),
                            right,
                        })
                    }
                    RecipeHover::FluidWell { .. } | RecipeHover::ExtraWell { .. } => None,
                });
        if let Some(event) = slot_click {
            self.panel_event(owner, event);
            return true;
        }
        let action = self.panel.recipes.as_ref().and_then(|pages| {
            let cached = pages.cached(layout);
            if cursor.0 < layout.grid.0
                || cursor.0 >= layout.grid.0 + layout.width()
                || cursor.1 < cached.top
                || cursor.1 >= cached.bottom
            {
                return None;
            }
            let page = pages.page.min(cached.slices.len() - 1);
            let slice = cached.slices[page];
            let x = layout.grid.0;
            let mut y = cached.top - slice.offset;
            for i in slice.start..slice.end {
                let r = &pages.recipes[i];
                let slots = r.slot_layout(layout.width());
                if self.screen != super::Screen::Creative
                    && r.action.is_some()
                    && inside(cursor, [x + slots.action.0, y + slots.action.1, 12.0, 12.0])
                {
                    return Some((i, r.action));
                }
                y += cached.heights[i];
            }
            None
        });
        if let Some((i, enabled)) = action {
            if enabled == Some(true) {
                self.audio
                    .play("minecraft:ui.button.click", None, 0.25, 1.0);
                self.panel_event(owner, BrowserEvent::Action(i as u32));
            }
            return true;
        }
        false
    }
}
