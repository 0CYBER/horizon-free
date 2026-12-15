use crate::*;

/// How the panel lays out a recipe of `panel_recipes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: a closed set the game draws, matched without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum RecipeLayout {
    /// A crafting grid of `width` x `height` slots, an arrow and the result.
    Grid,
    /// One input over a flame, an arrow and the result (furnaces, smokers,
    /// campfires).
    Cooking,
    /// One input, an arrow and the result (the stonecutter).
    Single,
    /// Template, base and addition, an arrow and the result.
    Smithing,
    /// A potion and an ingredient, an arrow and the result.
    Brewing,
}

/// One result of a recipe the panel shows (`panel_recipes`): a slot cycling
/// through `stacks`, one a second, and the chance in percent the recipe gives
/// it (`Some(25.0)` draws "25%"); `None` gives it every time.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct RecipeResult {
    /// The stacks the slot cycles through, at most 64.
    pub stacks: Vec<Stack>,
    /// The chance in percent, 0 to 100; `None` for every time.
    pub chance: Option<f32>,
}

impl RecipeResult {
    /// A result slot cycling through `stacks`, given every time.
    pub fn new(stacks: Vec<Stack>) -> Self {
        Self {
            stacks,
            chance: None,
        }
    }
}

/// What a generic recipe well (`RecipeWell`) draws inside its 16 × 16 slot.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum WellIcon {
    /// An item stack.
    Item(Stack),
    /// A fluid stack, drawn using its client fluid look or a tinted square.
    Fluid(FluidStack),
    /// A GUI-atlas sprite tinted with `0xAARRGGBB`, falling back to a flat
    /// `tint` square when the sprite is absent.
    Sprite {
        /// GUI-atlas sprite name (same space as `DrawContext::sprite`).
        name: String,
        /// `0xAARRGGBB` tint colour.
        tint: u32,
    },
}

/// One generic extra input or output well of a recipe (`RecipeView::extra_inputs` /
/// `RecipeView::extra_outputs`): an icon, a 64-bit amount, an optional unit suffix,
/// and optional hover tooltip lines.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct RecipeWell {
    /// What the well draws inside its slot.
    pub icon: WellIcon,
    /// Amount in the resource's own unit (`0` omits the text under the well).
    pub amount: i64,
    /// Optional unit suffix drawn under the well (e.g. `"mB"` or `"FE"`); empty
    /// defaults to `"mB"` for `WellIcon::Fluid` and bare digits otherwise
    /// (omitted when `amount == 0`).
    pub unit: String,
    /// Optional translation-ready tooltip lines shown on hover; empty falls back
    /// to the item tooltip for `WellIcon::Item`, the fluid tooltip for
    /// `WellIcon::Fluid`, and the exact formatted amount text for `WellIcon::Sprite`.
    pub tooltip: Vec<Text>,
}

impl RecipeWell {
    /// A well showing `icon` and `amount` with no custom unit or tooltip.
    pub fn new(icon: WellIcon, amount: i64) -> Self {
        Self {
            icon,
            amount,
            unit: String::new(),
            tooltip: Vec::new(),
        }
    }

    /// Attach a unit suffix (e.g. `"FE"` or `"mB"`).
    pub fn with_unit(mut self, unit: impl Into<String>) -> Self {
        self.unit = unit.into();
        self
    }

    /// Attach custom tooltip lines shown when hovering this well.
    pub fn with_tooltip(mut self, tooltip: Vec<Text>) -> Self {
        self.tooltip = tooltip;
        self
    }
}

/// A recipe the panel shows (`panel_recipes`), laid out by the game with its
/// own slots, arrow and buttons. Each slot, and each result, cycles through
/// its stacks, one a second; an empty slot shows nothing.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct RecipeView {
    /// How the recipe is drawn.
    pub layout: RecipeLayout,
    /// The grid's size (`Grid` only), 1 to 3 each; slots past it continue in
    /// rows under it, 27 in all.
    pub width: u32,
    /// The grid's height, as `width`.
    pub height: u32,
    /// Each slot's stacks, at most 64 each: a grid's row by row, else the
    /// layout's inputs in order (`Smithing`: template, base, addition).
    pub slots: Vec<Vec<Stack>>,
    /// Up to four, left to right after the arrow.
    pub results: Vec<RecipeResult>,
    /// Fluids the recipe takes, `amount` in millibuckets, each in a well with
    /// its amount under it; at most eight. A well shows the fluid's client
    /// look (`data/<mod>/horizon/fluid/`: sprite and tint), a flat square of
    /// vanilla's colour for water and lava, and else grey.
    pub fluid_inputs: Vec<FluidStack>,
    /// Fluids the recipe gives, as `fluid_inputs`.
    pub fluid_outputs: Vec<FluidStack>,
    /// Generic extra input wells (e.g. chemicals, energy, custom sprites),
    /// at most `RecipeView::MAX_WELLS` (8).
    pub extra_inputs: Vec<RecipeWell>,
    /// Generic extra output wells, at most `RecipeView::MAX_WELLS` (8).
    pub extra_outputs: Vec<RecipeWell>,
    /// A short line under the recipe (a cooking time), or "".
    pub note: String,
    /// The action button beside it (a viewer's "+"), heard as
    /// `PanelEvent::Action`: none, enabled (`Some(true)`) or shown greyed.
    pub action: Option<bool>,
}

impl RecipeView {
    /// Maximum number of extra input or output wells shown per side.
    pub const MAX_WELLS: usize = 8;

    /// A recipe of `layout` with these slots and results, in a 1 x 1 grid,
    /// with no fluids, extra wells, note or action button: set those fields after.
    pub fn new(layout: RecipeLayout, slots: Vec<Vec<Stack>>, results: Vec<RecipeResult>) -> Self {
        Self {
            layout,
            width: 1,
            height: 1,
            slots,
            results,
            fluid_inputs: Vec::new(),
            fluid_outputs: Vec::new(),
            extra_inputs: Vec::new(),
            extra_outputs: Vec::new(),
            note: String::new(),
            action: None,
        }
    }

    /// Attach generic extra input and output wells (at most `Self::MAX_WELLS` per side).
    pub fn with_extra_wells(
        mut self,
        extra_inputs: Vec<RecipeWell>,
        extra_outputs: Vec<RecipeWell>,
    ) -> Self {
        self.extra_inputs = extra_inputs;
        self.extra_outputs = extra_outputs;
        self
    }
}
