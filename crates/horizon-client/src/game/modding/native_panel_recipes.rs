//! A mod's recipes shown in its item panel's place (`native_panel_recipes`,
//! or `browser.set-recipes` of a WebAssembly mod, docs/modding/src/how-to/content-mods.md), laid out by the game with its own slots, arrows and
//! buttons, paged to the panel's height, under a title and a back button.
//! The mod hears clicks on their slots, extra wells, fluid wells, action
//! buttons, the back button and page turns.
use super::{
    Game,
    native_hooks::{
        NativeRecipeLayout as BrowserLayout, NativeRecipeResult as BrowserResult,
        NativeRecipeView as BrowserRecipe, PanelEvent as BrowserEvent,
    },
    native_panel::{BrowserTooltip, Layout, Owner, browser_stack, inside, page_counter},
};
use horizon_client::{
    hud::{HudBatch, rgba},
    items::ItemStack,
};
use mod_api::Stack as BrowserStack;
use std::{cell::RefCell, time::Instant};

const SLOT: f32 = 18.0;
/// The most columns and rows of a recipe's grid.
const RECIPE_SIDE: u32 = 9;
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
const RECIPES: usize = 4096;
const RECIPE_SLOTS: usize = 81;
const RESULTS: usize = 12;
const FLUIDS: usize = 8;
const EXTRA_WELLS: usize = mod_api::RecipeView::MAX_WELLS;
const SLOT_STACKS: usize = 64;
const TABS: usize = 64;

/// Size limits beside the count limits: text is cut, oversized stacks and
/// tooltip lines are left out, and the page budgets bound the whole page.
const TITLE_BYTES: usize = 256;
const NOTE_BYTES: usize = 1024;
const UNIT_BYTES: usize = 32;
const SPRITE_NAME_BYTES: usize = 256;
const TOOLTIP_LINES: usize = 32;
const TOOLTIP_BYTES: usize = 8 * 1024;
const STACK_COMPONENT_BYTES: usize = 64 * 1024;
const PAGE_STACKS: usize = 1 << 20;
const PAGE_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;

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
            list.retain(|s| s.components.len() <= STACK_COMPONENT_BYTES);
            // Filtering keeps the backing store; release what was discarded
            // so the count cap is also a memory cap.
            list.shrink_to_fit();
            list
        };
        let mut recipes: Vec<BrowserRecipe> = recipes
            .into_iter()
            .take(RECIPES)
            .map(|r| BrowserRecipe {
                layout: r.layout,
                width: r.width.clamp(1, RECIPE_SIDE),
                height: r.height.clamp(1, RECIPE_SIDE),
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
                extra_inputs: r
                    .extra_inputs
                    .into_iter()
                    .take(EXTRA_WELLS)
                    .map(cap_well)
                    .collect(),
                extra_outputs: r
                    .extra_outputs
                    .into_iter()
                    .take(EXTRA_WELLS)
                    .map(cap_well)
                    .collect(),
                note: cut_text(&r.note, NOTE_BYTES),
                action: r.action,
            })
            .collect();
        let mut tabs: Vec<BrowserStack> = tabs.into_iter().take(TABS).collect();
        for tab in &mut tabs {
            cap_stack_components(tab);
        }
        apply_page_budgets(&mut recipes, &mut tabs, PAGE_STACKS, PAGE_PAYLOAD_BYTES);
        shrink_page(&mut recipes, &mut tabs);
        (!recipes.is_empty()).then(|| Self {
            title: cut_text(title, TITLE_BYTES),
            tabs,
            tab,
            recipes,
        })
    }
}

/// Cut at a UTF-8 character boundary, text at the limit kept whole.
fn cut_text(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn cap_stack_components(stack: &mut BrowserStack) {
    if stack.components.len() > STACK_COMPONENT_BYTES {
        // Replace, not clear: clear keeps the oversized allocation.
        stack.components = String::new();
    }
}

fn cap_well(mut well: mod_api::RecipeWell) -> mod_api::RecipeWell {
    well.unit = cut_text(&well.unit, UNIT_BYTES);
    match &mut well.icon {
        mod_api::WellIcon::Item(stack) => cap_stack_components(stack),
        mod_api::WellIcon::Sprite { name, .. } if name.len() > SPRITE_NAME_BYTES => {
            *name = String::new();
        }
        _ => {}
    }
    well.tooltip.truncate(TOOLTIP_LINES);
    let mut total = 0usize;
    let mut kept = 0usize;
    for line in &well.tooltip {
        let remaining = TOOLTIP_BYTES - total;
        let bytes = text_encoded_bytes(line, remaining);
        if bytes > remaining {
            break;
        }
        total += bytes;
        kept += 1;
    }
    well.tooltip.truncate(kept);
    well
}

fn tag_encoded_bytes(tag: &mod_api::Tag, limit: usize) -> usize {
    let mut total = 0usize;
    let mut pending: Vec<&mod_api::Tag> = vec![tag];
    while let Some(node) = pending.pop() {
        total = total.saturating_add(16);
        if total > limit {
            return total;
        }
        match node {
            mod_api::Tag::End
            | mod_api::Tag::Byte(_)
            | mod_api::Tag::Short(_)
            | mod_api::Tag::Int(_)
            | mod_api::Tag::Long(_)
            | mod_api::Tag::Float(_)
            | mod_api::Tag::Double(_) => {}
            mod_api::Tag::String(s) => {
                total = total.saturating_add(s.0.len().saturating_mul(2));
            }
            mod_api::Tag::ByteArray(bytes) => {
                total = total.saturating_add(bytes.len());
            }
            mod_api::Tag::List(items) => {
                pending.extend(items.iter());
            }
            mod_api::Tag::Compound(map) => {
                for (key, value) in map {
                    total = total.saturating_add(key.0.len().saturating_mul(2));
                    pending.push(value);
                }
            }
            mod_api::Tag::IntArray(values) => {
                total = total.saturating_add(values.len().saturating_mul(4));
            }
            mod_api::Tag::LongArray(values) => {
                total = total.saturating_add(values.len().saturating_mul(8));
            }
        }
        if total > limit {
            return total;
        }
    }
    total
}

/// A string as encoded: its bytes plus a length prefix, rounded up.
fn str_encoded_bytes(value: &str) -> usize {
    value.len().saturating_add(8)
}

fn text_encoded_bytes(text: &mod_api::Text, limit: usize) -> usize {
    enum Work<'a> {
        Text(&'a mod_api::Text),
        Tag(&'a mod_api::Tag),
    }
    let mut total = 0usize;
    let mut pending = vec![Work::Text(text)];
    while let Some(work) = pending.pop() {
        match work {
            Work::Text(text) => {
                // Fixed fields beside the strings: content and style
                // discriminants, option tags, the shadow colour and the
                // five decoration flags, and the children count.
                total = total.saturating_add(64);
                if total > limit {
                    return total;
                }
                match &text.content {
                    mod_api::text::TextContent::Literal(s) => {
                        total = total.saturating_add(str_encoded_bytes(s))
                    }
                    mod_api::text::TextContent::Translatable {
                        key,
                        fallback,
                        arguments,
                    } => {
                        total = total.saturating_add(str_encoded_bytes(key));
                        if let Some(fallback) = fallback {
                            total = total.saturating_add(str_encoded_bytes(fallback));
                        }
                        pending.extend(arguments.iter().map(Work::Text));
                    }
                    mod_api::text::TextContent::Keybind(s) => {
                        total = total.saturating_add(str_encoded_bytes(s))
                    }
                    mod_api::text::TextContent::Selector { pattern, separator } => {
                        total = total.saturating_add(str_encoded_bytes(pattern));
                        if let Some(separator) = separator {
                            pending.push(Work::Text(separator));
                        }
                    }
                    mod_api::text::TextContent::Score { name, objective } => {
                        total = total.saturating_add(str_encoded_bytes(name));
                        total = total.saturating_add(str_encoded_bytes(objective));
                    }
                    mod_api::text::TextContent::Nbt {
                        path,
                        source,
                        separator,
                        ..
                    } => {
                        total = total.saturating_add(str_encoded_bytes(path));
                        total = total.saturating_add(match source {
                            mod_api::text::TextNbtSource::Block(s)
                            | mod_api::text::TextNbtSource::Entity(s)
                            | mod_api::text::TextNbtSource::Storage(s) => str_encoded_bytes(s),
                        });
                        if let Some(separator) = separator {
                            pending.push(Work::Text(separator));
                        }
                    }
                    mod_api::text::TextContent::Object(object) => match object {
                        mod_api::text::TextObject::Player {
                            profile, fallback, ..
                        } => {
                            if profile.id.is_some() {
                                total = total.saturating_add(16);
                            }
                            if let Some(name) = &profile.name {
                                total = total.saturating_add(str_encoded_bytes(name));
                            }
                            for property in &profile.properties {
                                total =
                                    total.saturating_add(16 + str_encoded_bytes(&property.name));
                                total = total.saturating_add(str_encoded_bytes(&property.value));
                                if let Some(signature) = &property.signature {
                                    total = total.saturating_add(str_encoded_bytes(signature));
                                }
                                pending.push(Work::Tag(&property.metadata));
                            }
                            pending.push(Work::Tag(&profile.metadata));
                            if let Some(fallback) = fallback {
                                pending.push(Work::Text(fallback));
                            }
                        }
                        mod_api::text::TextObject::Atlas {
                            atlas,
                            sprite,
                            fallback,
                        } => {
                            total = total.saturating_add(str_encoded_bytes(atlas));
                            total = total.saturating_add(str_encoded_bytes(sprite));
                            if let Some(fallback) = fallback {
                                pending.push(Work::Text(fallback));
                            }
                        }
                    },
                }
                if total > limit {
                    return total;
                }
                let style = &text.style;
                if let Some(color) = &style.color {
                    total = total.saturating_add(str_encoded_bytes(color));
                }
                if let Some(insertion) = &style.insertion {
                    total = total.saturating_add(str_encoded_bytes(insertion));
                }
                if let Some(font) = &style.font {
                    total = total.saturating_add(str_encoded_bytes(font));
                }
                if let Some(click) = &style.click {
                    match click {
                        mod_api::text::TextClick::OpenUrl(s)
                        | mod_api::text::TextClick::SuggestCommand(s)
                        | mod_api::text::TextClick::RunCommand(s)
                        | mod_api::text::TextClick::CopyToClipboard(s) => {
                            total = total.saturating_add(str_encoded_bytes(s));
                        }
                        // The page number itself.
                        mod_api::text::TextClick::ChangePage(_) => total = total.saturating_add(4),
                        mod_api::text::TextClick::ShowDialog(tag) => pending.push(Work::Tag(tag)),
                        mod_api::text::TextClick::Custom { id, payload } => {
                            total = total.saturating_add(str_encoded_bytes(id));
                            if let Some(payload) = payload {
                                pending.push(Work::Tag(payload));
                            }
                        }
                    }
                }
                if let Some(hover) = &style.hover {
                    match hover {
                        mod_api::text::TextHover::Text(text) => pending.push(Work::Text(text)),
                        mod_api::text::TextHover::Item { id, components, .. } => {
                            // The display count beside the id.
                            total = total.saturating_add(4 + str_encoded_bytes(id));
                            if let Some(components) = components {
                                pending.push(Work::Tag(components));
                            }
                        }
                        mod_api::text::TextHover::Entity { kind, name, .. } => {
                            // The entity UUID beside the kind.
                            total = total.saturating_add(16 + str_encoded_bytes(kind));
                            if let Some(name) = name {
                                pending.push(Work::Text(name));
                            }
                        }
                    }
                }
                pending.push(Work::Tag(&style.metadata));
                pending.push(Work::Tag(&text.metadata));
                pending.extend(text.children.iter().map(Work::Text));
                if total > limit {
                    return total;
                }
            }
            Work::Tag(tag) => {
                if total > limit {
                    return total;
                }
                let bytes = tag_encoded_bytes(tag, limit - total);
                total = total.saturating_add(bytes);
                if total > limit {
                    return total;
                }
            }
        }
    }
    total
}

fn spend(stack: &BrowserStack, stacks_left: &mut usize, bytes_left: &mut usize) -> bool {
    let bytes = stack.components.len();
    if *stacks_left == 0 || bytes > *bytes_left {
        return false;
    }
    *stacks_left -= 1;
    *bytes_left -= bytes;
    true
}

fn keep_alternatives(
    stacks: &mut Vec<BrowserStack>,
    first_kept: bool,
    stacks_left: &mut usize,
    bytes_left: &mut usize,
) {
    let mut index = 0usize;
    stacks.retain(|stack| {
        let keep = if index == 0 {
            first_kept
        } else {
            spend(stack, stacks_left, bytes_left)
        };
        index += 1;
        keep
    });
}

/// Spends a retained icon against the budgets: it always reserves one stack
/// entry, even when its components are cleared for payload, so alternatives
/// cannot take the place it keeps.
fn spend_icon(stack: &mut BrowserStack, stacks_left: &mut usize, bytes_left: &mut usize) {
    if *stacks_left > 0 {
        *stacks_left -= 1;
        if stack.components.len() <= *bytes_left {
            *bytes_left -= stack.components.len();
            return;
        }
    }
    stack.components = String::new();
}

/// Releases the backing store of everything filtering or truncating cut, so
/// the page bounds hold as a memory limit and not only a count limit.
fn shrink_page(recipes: &mut Vec<BrowserRecipe>, tabs: &mut Vec<BrowserStack>) {
    recipes.shrink_to_fit();
    tabs.shrink_to_fit();
    for tab in tabs.iter_mut() {
        tab.components.shrink_to_fit();
    }
    for recipe in recipes.iter_mut() {
        recipe.slots.shrink_to_fit();
        recipe.results.shrink_to_fit();
        recipe.fluid_inputs.shrink_to_fit();
        recipe.fluid_outputs.shrink_to_fit();
        recipe.extra_inputs.shrink_to_fit();
        recipe.extra_outputs.shrink_to_fit();
        recipe.note.shrink_to_fit();
        for stacks in recipe
            .slots
            .iter_mut()
            .chain(recipe.results.iter_mut().map(|result| &mut result.stacks))
        {
            stacks.shrink_to_fit();
            for stack in stacks.iter_mut() {
                stack.components.shrink_to_fit();
            }
        }
        for well in recipe
            .extra_inputs
            .iter_mut()
            .chain(recipe.extra_outputs.iter_mut())
        {
            well.unit.shrink_to_fit();
            well.tooltip.shrink_to_fit();
            match &mut well.icon {
                mod_api::WellIcon::Item(stack) => stack.components.shrink_to_fit(),
                mod_api::WellIcon::Sprite { name, .. } => name.shrink_to_fit(),
                _ => {}
            }
        }
    }
}

fn apply_page_budgets(
    recipes: &mut [BrowserRecipe],
    tabs: &mut [BrowserStack],
    stack_limit: usize,
    payload_limit: usize,
) {
    let mut stacks_left = stack_limit;
    let mut bytes_left = payload_limit;

    // (1) First stack of every slot and result. All first stacks fit the
    // stack budget at the count limits, but payload can cut later ones.
    let mut first_kept: Vec<(Vec<bool>, Vec<bool>)> = Vec::with_capacity(recipes.len());
    for recipe in recipes.iter() {
        let slots = recipe
            .slots
            .iter()
            .map(|stacks| {
                stacks
                    .first()
                    .is_some_and(|first| spend(first, &mut stacks_left, &mut bytes_left))
            })
            .collect();
        let results = recipe
            .results
            .iter()
            .map(|result| {
                result
                    .stacks
                    .first()
                    .is_some_and(|first| spend(first, &mut stacks_left, &mut bytes_left))
            })
            .collect();
        first_kept.push((slots, results));
    }

    // (2) Tab icons then extra-well item icons: place kept and a stack entry
    // reserved, components cleared if the payload does not fit.
    for tab in tabs.iter_mut() {
        spend_icon(tab, &mut stacks_left, &mut bytes_left);
    }
    for recipe in recipes.iter_mut() {
        for well in recipe
            .extra_inputs
            .iter_mut()
            .chain(recipe.extra_outputs.iter_mut())
        {
            if let mod_api::WellIcon::Item(stack) = &mut well.icon {
                spend_icon(stack, &mut stacks_left, &mut bytes_left);
            }
        }
    }

    // (3) Alternative cycle stacks.
    for (recipe, (slots_kept, results_kept)) in recipes.iter_mut().zip(&first_kept) {
        for (stacks, &kept) in recipe.slots.iter_mut().zip(slots_kept) {
            keep_alternatives(stacks, kept, &mut stacks_left, &mut bytes_left);
        }
        for (result, &kept) in recipe.results.iter_mut().zip(results_kept) {
            keep_alternatives(&mut result.stacks, kept, &mut stacks_left, &mut bytes_left);
        }
    }

    // (4) Tooltip lines, whole only, dropped from the end.
    for recipe in recipes.iter_mut() {
        for well in recipe
            .extra_inputs
            .iter_mut()
            .chain(recipe.extra_outputs.iter_mut())
        {
            let mut kept = 0usize;
            for line in &well.tooltip {
                let bytes = text_encoded_bytes(line, bytes_left);
                if bytes > bytes_left {
                    break;
                }
                bytes_left -= bytes;
                kept += 1;
            }
            well.tooltip.truncate(kept);
        }
    }
}

/// One recipe as the game draws it.
pub(super) struct Shown {
    /// The recipe as the mod sent it, within the count and size caps.
    sent: BrowserRecipe,
    layout: BrowserLayout,
    width: usize,
    height: usize,
    /// Each result's chance as it is written under it ("25%"), in order; its
    /// length is the number of result slots at the end.
    chances: Vec<Option<String>>,
    /// Kept slot stacks (results last) and well counts, for layout.
    slot_count: usize,
    fluid_input_count: usize,
    fluid_output_count: usize,
    extra_input_count: usize,
    extra_output_count: usize,
    note: String,
    action: Option<bool>,
    resolved: RefCell<Option<Resolved>>,
}

/// One recipe resolved for drawing, filled when its page is first shown.
struct Resolved {
    slots: Vec<Vec<(BrowserStack, ItemStack)>>,
    fluid_inputs: Vec<Well>,
    fluid_outputs: Vec<Well>,
    extra_inputs: Vec<ExtraWell>,
    extra_outputs: Vec<ExtraWell>,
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
enum RecipeHover {
    Slot {
        recipe: usize,
        slot: usize,
        sent: BrowserStack,
        stack: ItemStack,
    },
    FluidWell {
        recipe: usize,
        slot: usize,
        fluid: mod_api::FluidStack,
    },
    ExtraWell {
        recipe: usize,
        slot: usize,
        well: ExtraWell,
    },
}

/// The recipes a panel shows, and its page.
pub(super) struct Pages {
    title: String,
    /// The tabs' icons and the selected one.
    tabs: Vec<(BrowserStack, Option<ItemStack>)>,
    tab: usize,
    tab_anchor: usize,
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
    ) -> Self {
        let (title, list, tab) = (&shown.title, &shown.recipes, shown.tab as usize);
        let kept = old.filter(|o| o.title == *title && o.tab == tab);
        let recipes = list
            .iter()
            .map(|r| Shown {
                sent: r.clone(),
                layout: r.layout,
                width: r.width as usize,
                height: r.height as usize,
                chances: r
                    .results
                    .iter()
                    .map(|res| res.chance.map(chance_text))
                    .collect(),
                slot_count: r.slots.len() + r.results.len(),
                fluid_input_count: r.fluid_inputs.len(),
                fluid_output_count: r.fluid_outputs.len(),
                extra_input_count: r.extra_inputs.len(),
                extra_output_count: r.extra_outputs.len(),
                note: r.note.clone(),
                action: r.action,
                resolved: RefCell::new(None),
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
            tab_anchor: kept.as_ref().map_or(tab, |o| o.tab_anchor),
            recipes,
            page: kept.as_ref().map_or(0, |o| o.page),
            since: kept.map_or_else(Instant::now, |o| o.since),
            cache: RefCell::new(None),
        }
    }

    /// Resolves the recipes on the current page, filling their caches once.
    fn resolve_shown(
        &self,
        layout: &Layout,
        items: &horizon_client::items::Items,
        display_item: &impl Fn(&str) -> String,
        measure_width: &impl Fn(&str) -> f32,
    ) {
        let slice = {
            let cached = self.cached(layout);
            let page = self.page.min(cached.slices.len() - 1);
            cached.slices[page]
        };
        for i in slice.start..slice.end {
            let r = &self.recipes[i];
            if r.resolved.borrow().is_some() {
                continue;
            }
            let sent = &r.sent;
            let cycle = |stacks: &[BrowserStack]| -> Vec<(BrowserStack, ItemStack)> {
                stacks
                    .iter()
                    .filter_map(|s| Some((s.clone(), browser_stack(items, s)?)))
                    .collect()
            };
            let mut slots: Vec<_> = sent.slots.iter().map(|s| cycle(s)).collect();
            slots.extend(sent.results.iter().map(|res| cycle(&res.stacks)));
            let resolved = Resolved {
                slots,
                fluid_inputs: sent.fluid_inputs.iter().map(Well::new).collect(),
                fluid_outputs: sent.fluid_outputs.iter().map(Well::new).collect(),
                extra_inputs: sent
                    .extra_inputs
                    .iter()
                    .map(|w| ExtraWell::new(items, w, display_item, measure_width))
                    .collect(),
                extra_outputs: sent
                    .extra_outputs
                    .iter()
                    .map(|w| ExtraWell::new(items, w, display_item, measure_width))
                    .collect(),
            };
            *r.resolved.borrow_mut() = Some(resolved);
        }
    }

    /// Re-resolves the tab icons against a refreshed item table, keeping the
    /// resolved recipes: an item-list update is not a recipe change.
    pub(super) fn refresh_tabs(&mut self, items: &horizon_client::items::Items) {
        for (sent, resolved) in &mut self.tabs {
            *resolved = browser_stack(items, sent);
        }
    }

    #[cfg(test)]
    fn resolved_count(&self) -> usize {
        self.recipes
            .iter()
            .filter(|r| r.resolved.borrow().is_some())
            .count()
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

    fn slot_now(&self, recipe: usize, slot: usize) -> Option<(BrowserStack, ItemStack)> {
        let r = self.recipes.get(recipe)?;
        let resolved = r.resolved.borrow();
        let stacks = resolved.as_ref()?.slots.get(slot)?;
        if stacks.is_empty() {
            return None;
        }
        let n = self.since.elapsed().as_secs() as usize;
        stacks.get(n % stacks.len()).cloned()
    }

    /// Hit-test slots, fluid wells, and extra wells inside the clipped recipe viewport.
    fn hover_at(&self, layout: &Layout, cursor: (f32, f32)) -> Option<RecipeHover> {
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
                for k in 0..r.slot_count {
                    let Some((sx, sy)) = slots.slot_pos(k) else {
                        continue;
                    };
                    let side = slots.slot_side(k);
                    if inside(cursor, [x + sx, y + sy, side, side])
                        && let Some((sent, stack)) = self.slot_now(i, k)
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
                    for (j, fluid) in r.sent.fluid_inputs.iter().enumerate() {
                        let (sx, sy) = wells.fluid_input_pos(j);
                        if inside(cursor, [x + sx, y + sy, SLOT, SLOT]) {
                            let fluid = r
                                .resolved
                                .borrow()
                                .as_ref()
                                .and_then(|res| res.fluid_inputs.get(j))
                                .map_or_else(|| fluid.clone(), |well| well.stack.clone());
                            return Some(RecipeHover::FluidWell {
                                recipe: i,
                                slot: r.fluid_input_slot(j),
                                fluid,
                            });
                        }
                    }
                    for j in 0..r.extra_input_count {
                        let (sx, sy) = wells.extra_input_pos(j);
                        if inside(cursor, [x + sx, y + sy, SLOT, SLOT]) {
                            let well = r
                                .resolved
                                .borrow()
                                .as_ref()
                                .and_then(|res| res.extra_inputs.get(j))
                                .cloned();
                            if let Some(well) = well {
                                return Some(RecipeHover::ExtraWell {
                                    recipe: i,
                                    slot: r.slot_count + j,
                                    well,
                                });
                            }
                        }
                    }
                    for (j, fluid) in r.sent.fluid_outputs.iter().enumerate() {
                        let (sx, sy) = wells.fluid_output_pos(j);
                        if inside(cursor, [x + sx, y + sy, SLOT, SLOT]) {
                            let fluid = r
                                .resolved
                                .borrow()
                                .as_ref()
                                .and_then(|res| res.fluid_outputs.get(j))
                                .map_or_else(|| fluid.clone(), |well| well.stack.clone());
                            return Some(RecipeHover::FluidWell {
                                recipe: i,
                                slot: r.fluid_output_slot(j),
                                fluid,
                            });
                        }
                    }
                    for j in 0..r.extra_output_count {
                        let (sx, sy) = wells.extra_output_pos(j);
                        if inside(cursor, [x + sx, y + sy, SLOT, SLOT]) {
                            let well = r
                                .resolved
                                .borrow()
                                .as_ref()
                                .and_then(|res| res.extra_outputs.get(j))
                                .cloned();
                            if let Some(well) = well {
                                return Some(RecipeHover::ExtraWell {
                                    recipe: i,
                                    slot: r.slot_count + r.extra_input_count + j,
                                    well,
                                });
                            }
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
    /// An input cell's size (`grid_cell`).
    cell: f32,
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
                    (i % self.grid_w) as f32 * self.cell,
                    (i / self.grid_w) as f32 * self.cell,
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

    /// The size slot `k` is drawn and hit at: only a grid's inputs shrink.
    fn slot_side(&self, k: usize) -> f32 {
        if k < self.input_count {
            self.cell
        } else {
            SLOT
        }
    }
}

/// A grid's cell size: 18 px, less where more than three columns don't fit in `room`.
fn grid_cell(columns: usize, room: f32) -> f32 {
    if columns <= 3 {
        return SLOT;
    }
    (room / columns as f32).clamp(1.0, SLOT)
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
        self.fluid_input_count > 0
            || self.fluid_output_count > 0
            || self.extra_input_count > 0
            || self.extra_output_count > 0
    }

    /// Slot index of kept fluid input `j`: after kept slots, results, extra
    /// inputs and extra outputs.
    fn fluid_input_slot(&self, j: usize) -> usize {
        self.slot_count + self.extra_input_count + self.extra_output_count + j
    }

    /// Slot index of kept fluid output `j`: after kept fluid inputs.
    fn fluid_output_slot(&self, j: usize) -> usize {
        self.fluid_input_slot(self.fluid_input_count) + j
    }

    /// The inputs' block size and grid dimensions.
    fn input_block_size(&self, room: f32) -> ((f32, f32), usize, usize) {
        let inputs = self.slot_count - self.chances.len();
        match self.layout {
            BrowserLayout::Grid => {
                // Slots past the grid continue in rows under it.
                let w = self.width.max(1);
                let h = self.height.max(1).max(inputs.div_ceil(w));
                let cell = grid_cell(w, room);
                ((w as f32 * cell, h as f32 * cell), w, h)
            }
            // The input over the flame.
            BrowserLayout::Cooking => ((SLOT, 2.0 * SLOT), 1, 1),
            BrowserLayout::Single => ((SLOT, SLOT), 1, 1),
            BrowserLayout::Smithing => ((3.0 * SLOT, SLOT), 3, 1),
            BrowserLayout::Brewing => ((2.0 * SLOT, SLOT), 2, 1),
        }
    }

    /// The step between results and the lines of chances under them, `room`
    /// wide: with a chance they step wide enough for its text when that fits
    /// on the row, else slot to slot with every other chance a line lower, so
    /// two never touch. Four or fewer results keep the one-row rule; more wrap
    /// and apply the same rule per row.
    fn result_step(&self, room: f32, origin: f32) -> (f32, f32) {
        let n = self.chances.len();
        if !self.chances.iter().any(Option::is_some) {
            return (SLOT, 0.0);
        }
        let first = if n <= 4 {
            self.input_block_size(room).0.0 + 32.0
        } else {
            origin
        };
        let fits =
            |count: usize, step: f32| first + count.saturating_sub(1) as f32 * step + SLOT <= room;
        if fits(n, CHANCE_STEP) {
            (CHANCE_STEP, 1.0)
        } else if fits(n, SLOT) || n <= 4 {
            (SLOT, if n > 1 { 2.0 } else { 1.0 })
        } else if n > 1 && first + CHANCE_STEP + SLOT <= room {
            (CHANCE_STEP, 1.0)
        } else {
            (SLOT, if n > 1 { 2.0 } else { 1.0 })
        }
    }

    fn slot_layout(&self, room: f32) -> SlotLayout {
        let ((w, h), grid_w, grid_h) = self.input_block_size(room);
        let cell = if self.layout == BrowserLayout::Grid {
            grid_cell(grid_w, room)
        } else {
            SLOT
        };
        let input_count = self.slot_count - self.chances.len();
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
        let (result_step, chance_lines) = self.result_step(room, first_result.0);
        let result_columns = 1 + ((room - first_result.0 - SLOT) / result_step).floor() as usize;
        let last = result_count.saturating_sub(1);
        let last_result = (
            first_result.0 + (last % result_columns) as f32 * result_step,
            first_result.1 + (last / result_columns) as f32 * (SLOT + chance_lines * CHANCE_TEXT),
        );
        let action = if (result_count > 4 || result_count <= result_columns)
            && last_result.0 + SLOT + 16.0 <= room
        {
            (last_result.0 + SLOT + 4.0, last_result.1 + 3.0)
        } else {
            // Under the last row, past the lines its chance is written on.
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
            cell,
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
        let total_inputs = self.fluid_input_count + self.extra_input_count;
        let total_outputs = self.fluid_output_count + self.extra_output_count;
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
            fluid_inputs_len: self.fluid_input_count,
            fluid_outputs_len: self.fluid_output_count,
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

/// A click on a hovered recipe slot, extra well, or fluid well.
fn recipe_hover_click(hover: RecipeHover, right: bool) -> Option<BrowserEvent> {
    match hover {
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
        RecipeHover::FluidWell { recipe, slot, .. } => Some(BrowserEvent::SlotClicked {
            recipe: recipe as u32,
            slot: slot as u32,
            stack: None,
            right,
        }),
        RecipeHover::ExtraWell { .. } => None,
    }
}

/// The fluid a hovered well shows, with its recipe and slot index.
fn recipe_hover_fluid(hover: &RecipeHover) -> Option<(u32, u32, mod_api::FluidStack)> {
    match hover {
        RecipeHover::FluidWell {
            recipe,
            slot,
            fluid,
        } => Some((*recipe as u32, *slot as u32, fluid.clone())),
        RecipeHover::ExtraWell { recipe, slot, well } => well
            .pointed_fluid()
            .map(|fluid| (*recipe as u32, *slot as u32, fluid)),
        RecipeHover::Slot { .. } => None,
    }
}

/// The item a hovered recipe slot or extra well shows, as the mod sent it
/// and as a stack, for `PanelEvent::Key`.
fn recipe_hover_stack(hover: &RecipeHover) -> Option<(BrowserStack, ItemStack)> {
    match hover {
        RecipeHover::Slot { sent, stack, .. } => Some((sent.clone(), stack.clone())),
        RecipeHover::ExtraWell { well, .. } => well.pointed_stack(),
        RecipeHover::FluidWell { .. } => None,
    }
}

/// A chance as the panel writes it: a whole percent as "25%", else "12.5%".
fn chance_text(chance: f32) -> String {
    if (chance - chance.round()).abs() < 0.05 {
        format!("{}%", chance.round() as u32)
    } else {
        format!("{chance:.1}%")
    }
}

/// Keep space for recipe slots and page the icons independently. A fixed
/// row count keeps recipe hit boxes stable on the last, shorter tab page.
struct TabPage {
    first: usize,
    places: Vec<(f32, f32)>,
    next: Option<([f32; 4], usize)>,
    bottom: f32,
}
fn tab_page(pages: &Pages, layout: &Layout) -> TabPage {
    let count = pages.tabs.len();
    let top = layout.grid.1 + TITLE;
    let columns = ((layout.width() / TAB).floor() as usize).max(1);
    let rows = count
        .div_ceil(columns)
        .min((((layout.search[1] - top - 10.0 - 3.0 * SLOT) / TAB).floor() as usize).max(1));
    let paged = count > rows * columns;
    // Even the two-column panel has room for a slot and a 12 px arrow.
    let capacity = (rows * columns)
        .saturating_sub(usize::from(paged && columns > 1))
        .max(1);
    let first = pages.tab_anchor.min(count.saturating_sub(1)) / capacity * capacity;
    let places = (0..capacity.min(count - first))
        .map(|i| {
            (
                layout.grid.0 + (i % columns) as f32 * TAB,
                top + 3.0 + (i / columns) as f32 * TAB,
            )
        })
        .collect();
    let bottom = if count == 0 {
        top
    } else {
        top + 6.0 + rows as f32 * TAB
    };
    let next = paged.then(|| {
        (
            [
                layout.grid.0 + layout.width() - 12.0,
                bottom - TAB - 3.0,
                12.0,
                17.0,
            ],
            if first + capacity < count {
                first + capacity
            } else {
                0
            },
        )
    });
    TabPage {
        first,
        places,
        next,
        bottom,
    }
}
fn recipes_top(pages: &Pages, layout: &Layout) -> f32 {
    tab_page(pages, layout).bottom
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
        let tabs = tab_page(pages, layout);
        tabs.places.iter().enumerate().find_map(|(i, &(x, y))| {
            let i = tabs.first + i;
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
        {
            let names = &self.pack.names;
            let atlas = &self.gui.atlas;
            pages.resolve_shown(
                layout,
                world_items!(self),
                &|id| names.display_item(id),
                &|text| atlas.font.width(text),
            );
        }
        recipe_hover_stack(&pages.hover_at(layout, self.cursor.input())?)
    }
    /// The fluid well under the pointer on the recipe panel (plain fluid well
    /// or `WellIcon::Fluid` extra well), for `PanelEvent::KeyOverFluid`.
    pub(super) fn recipe_pointed_fluid(
        &self,
        layout: &Layout,
    ) -> Option<(u32, u32, mod_api::FluidStack)> {
        let pages = self.panel.recipes.as_ref()?;
        {
            let names = &self.pack.names;
            let atlas = &self.gui.atlas;
            pages.resolve_shown(
                layout,
                world_items!(self),
                &|id| names.display_item(id),
                &|text| atlas.font.width(text),
            );
        }
        recipe_hover_fluid(&pages.hover_at(layout, self.cursor.input())?)
    }
    /// The tooltip for whatever the pointer is hovering on the recipe panel.
    pub(super) fn recipe_panel_tooltip(&self, layout: &Layout) -> Option<BrowserTooltip> {
        if let Some((_, _, stack)) = self.recipe_tab_hovered(layout) {
            return Some(BrowserTooltip::Stack(stack));
        }
        let pages = self.panel.recipes.as_ref()?;
        {
            let names = &self.pack.names;
            let atlas = &self.gui.atlas;
            pages.resolve_shown(
                layout,
                world_items!(self),
                &|id| names.display_item(id),
                &|text| atlas.font.width(text),
            );
        }
        match pages.hover_at(layout, self.cursor.pixel())? {
            RecipeHover::Slot { stack, .. } => Some(BrowserTooltip::Stack(stack)),
            RecipeHover::FluidWell { fluid, .. } => Some(BrowserTooltip::Fluid(fluid)),
            RecipeHover::ExtraWell { well, .. } => well.tooltip_value(),
        }
    }

    /// Draws the title row, the page's recipes and the page arrows.
    pub(super) fn draw_browser_recipes(&mut self, batch: &mut HudBatch, layout: &Layout) {
        let Some(pages) = &self.panel.recipes else {
            return;
        };
        {
            let names = &self.pack.names;
            let atlas = &self.gui.atlas;
            pages.resolve_shown(
                layout,
                world_items!(self),
                &|id| names.display_item(id),
                &|text| atlas.font.width(text),
            );
        }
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
            let text = page_counter(page, pages_n, layout.width() - 24.0, |text| {
                HudBatch::text_width(atlas, text)
            });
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
            for k in 0..r.slot_count {
                if let Some((sx, sy)) = slots.slot_pos(k) {
                    let side = slots.slot_side(k);
                    let start = batch.vertices.len();
                    batch.sprite(atlas, "gui/sprites/container/slot", x + sx, y + sy);
                    if side != SLOT {
                        let scale = side / SLOT;
                        batch.scale_since(start, x + sx, y + sy, scale, scale);
                    }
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
            for k in 0..r.slot_count {
                let Some((sx, sy)) = slots.slot_pos(k) else {
                    continue;
                };
                let Some((_, stack)) = self.panel.recipes.as_ref().and_then(|p| p.slot_now(i, k))
                else {
                    continue;
                };
                let side = slots.slot_side(k);
                let scale = side / SLOT;
                let (inset, icon) = (scale, 16.0 * scale);
                let start = batch.vertices.len();
                self.draw_item(batch, &stack, x + sx + inset, y + sy + inset);
                if side != SLOT {
                    batch.scale_since(start, x + sx + inset, y + sy + inset, scale, scale);
                }
                let chance = k.checked_sub(inputs).and_then(|j| r.chances[j].as_deref());
                if let Some(text) = chance {
                    let atlas = &self.gui.atlas;
                    let w = HudBatch::text_width(atlas, text);
                    let col = if r.chances.len() <= 4 {
                        k - inputs
                    } else {
                        (k - inputs) % slots.result_columns
                    };
                    let line = if staggered && col % 2 == 1 {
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
                if cursor_in_viewport && inside(cursor, [x + sx, y + sy, side, side]) {
                    batch.fill(
                        &self.gui.atlas,
                        x + sx + inset,
                        y + sy + inset,
                        icon,
                        icon,
                        rgba(255, 255, 255, 128),
                    );
                }
                let name = self.pack.names.display_item(&stack.item);
                horizon_client::widgets::record_as(
                    &format!("{name} {i}:{k}"),
                    [x + sx + inset, y + sy + inset, icon, icon],
                    true,
                    horizon_client::widgets::Kind::Button,
                );
            }
            let fluid_inputs_n = r.fluid_input_count;
            let extra_inputs_n = r.extra_input_count;
            let fluid_outputs_n = r.fluid_output_count;
            let extra_outputs_n = r.extra_output_count;
            let slots_n = r.slot_count;
            let fluid_input_base = r.fluid_input_slot(0);
            let fluid_output_base = r.fluid_output_slot(0);
            let (fluid_inputs, fluid_outputs, extra_inputs, extra_outputs) = {
                let resolved = r.resolved.borrow();
                match resolved.as_ref() {
                    Some(resolved) => (
                        resolved.fluid_inputs.clone(),
                        resolved.fluid_outputs.clone(),
                        resolved.extra_inputs.clone(),
                        resolved.extra_outputs.clone(),
                    ),
                    None => (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
                }
            };
            for j in 0..fluid_inputs_n {
                let (sx, sy) = wells.fluid_input_pos(j);
                if let Some(well) = fluid_inputs.get(j) {
                    let slot = fluid_input_base + j;
                    self.draw_fluid_well(batch, well, x + sx, y + sy, (i, slot));
                }
            }
            for j in 0..extra_inputs_n {
                let (sx, sy) = wells.extra_input_pos(j);
                let Some(well) = extra_inputs.get(j) else {
                    continue;
                };
                self.draw_extra_well(
                    batch,
                    well,
                    (x + sx, y + sy),
                    (i, slots_n + j),
                    cursor_in_viewport.then_some(cursor),
                );
            }
            for j in 0..fluid_outputs_n {
                let (sx, sy) = wells.fluid_output_pos(j);
                if let Some(well) = fluid_outputs.get(j) {
                    let slot = fluid_output_base + j;
                    self.draw_fluid_well(batch, well, x + sx, y + sy, (i, slot));
                }
            }
            for j in 0..extra_outputs_n {
                let (sx, sy) = wells.extra_output_pos(j);
                let Some(well) = extra_outputs.get(j) else {
                    continue;
                };
                self.draw_extra_well(
                    batch,
                    well,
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

    /// A fluid's well: its slot, the sprite or colour in it and its amount
    /// under it. The slot square takes clicks and keys and is recorded as the
    /// enabled labelled widget and focus target; amount text stays drawn
    /// under it.
    fn draw_fluid_well(
        &self,
        batch: &mut HudBatch,
        well: &Well,
        x: f32,
        y: f32,
        (recipe, slot): (usize, usize),
    ) {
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
        record_fluid_well_widget(&well.label, (recipe, slot), x, y);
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
        let page = tab_page(pages, layout);
        if let Some((rect, _)) = page.next {
            let name = if inside(self.cursor.pixel(), rect) {
                "gui/sprites/recipe_book/page_forward_highlighted"
            } else {
                "gui/sprites/recipe_book/page_forward"
            };
            batch.sprite(&self.gui.atlas, name, rect[0], rect[1]);
            horizon_client::widgets::record(
                &self.translate_with_fallback("gui.recipebook.next_page", "Next Page"),
                rect,
                true,
            );
        }
        let tabs: Vec<Option<ItemStack>> = pages
            .tabs
            .iter()
            .skip(page.first)
            .take(page.places.len())
            .map(|t| t.1.clone())
            .collect();
        let selected = pages.tab;
        for (i, (&(x, y), stack)) in page.places.iter().zip(tabs).enumerate() {
            let i = page.first + i;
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

    /// A press on a page arrow: turns the page and gives the event the
    /// handler sends for it, `PanelEvent::Page` with the first recipe
    /// index of the page turned to, none elsewhere.
    fn page_press(
        pages: &mut Pages,
        layout: &Layout,
        cursor: (f32, f32),
        items: &horizon_client::items::Items,
        display_item: &impl Fn(&str) -> String,
        measure_width: &impl Fn(&str) -> f32,
    ) -> Option<BrowserEvent> {
        let cached = pages.cached(layout);
        let pages_n = cached.slices.len();
        let page = pages.page.min(pages_n - 1);
        let [back_arrow, forward] = layout.arrows();
        let to = if page > 0 && inside(cursor, [back_arrow.0, back_arrow.1, 12.0, 17.0]) {
            page - 1
        } else if page + 1 < pages_n && inside(cursor, [forward.0, forward.1, 12.0, 17.0]) {
            page + 1
        } else {
            return None;
        };
        let first_recipe = cached.slices[to].start as u32;
        drop(cached);
        pages.page = to;
        pages.resolve_shown(layout, items, display_item, measure_width);
        Some(BrowserEvent::Page(first_recipe))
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
        {
            let names = &self.pack.names;
            let atlas = &self.gui.atlas;
            pages.resolve_shown(
                layout,
                world_items!(self),
                &|id| names.display_item(id),
                &|text| atlas.font.width(text),
            );
        }
        let cursor = self.cursor.input();
        if let Some((rect, next)) = tab_page(pages, layout).next
            && inside(cursor, rect)
        {
            if let Some(p) = self.panel.recipes.as_mut() {
                p.tab_anchor = next;
            }
            self.audio
                .play("minecraft:ui.button.click", None, 0.25, 1.0);
            return true;
        }
        let page_event = {
            let items = world_items!(self);
            let names = &self.pack.names;
            let atlas = &self.gui.atlas;
            self.panel.recipes.as_mut().and_then(|pages| {
                Self::page_press(
                    pages,
                    layout,
                    cursor,
                    items,
                    &|id| names.display_item(id),
                    &|text| atlas.font.width(text),
                )
            })
        };
        if let Some(event) = page_event {
            self.audio
                .play("minecraft:ui.button.click", None, 0.25, 1.0);
            self.panel_event(owner, event);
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
        let slot_click = self
            .panel
            .recipes
            .as_ref()
            .and_then(|pages| recipe_hover_click(pages.hover_at(layout, cursor)?, right));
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

/// Record a fluid well as the enabled button it is: labelled with its
/// recipe and slot so duplicate wells stay distinct, on the slot square
/// that takes the press, which is also its focus target.
fn record_fluid_well_widget(label: &str, (recipe, slot): (usize, usize), x: f32, y: f32) {
    let rect = [x, y, SLOT, SLOT];
    horizon_client::widgets::record_as(
        &format!("{label} {recipe}:{slot}"),
        rect,
        true,
        horizon_client::widgets::Kind::Button,
    );
    horizon_client::widgets::target(rect);
}
