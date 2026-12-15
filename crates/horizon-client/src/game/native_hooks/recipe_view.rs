use mod_api::FluidStack;

/// How the panel lays out a recipe of `native_panel_recipes`.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NativeRecipeLayout {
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

/// One result of a recipe the panel shows (`native_panel_recipes`): a slot
/// cycling through `stacks`, one a second, and the chance in percent the recipe
/// gives it (`Some(25.0)` draws "25%"); `None` gives it every time.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NativeRecipeResult {
    pub(crate) stacks: Vec<mod_api::Stack>,
    pub(crate) chance: Option<f32>,
}

/// A recipe the panel shows (`native_panel_recipes`). Each slot, and each
/// result, cycles through its stacks, one a second; an empty slot shows
/// nothing. A crafting recipe has one result and no chance.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NativeRecipeView {
    pub(crate) layout: NativeRecipeLayout,
    /// The grid's size (`Grid` only), at most 3 x 3; slots past it continue
    /// in rows under it, 27 in all.
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) slots: Vec<Vec<mod_api::Stack>>,
    /// Up to four, left to right after the arrow.
    pub(crate) results: Vec<NativeRecipeResult>,
    /// Fluids the recipe takes and gives, `amount` in millibuckets, each in
    /// a well with its amount under it; at most eight each. A well shows the
    /// fluid's client look (`data/<mod>/horizon/fluid/`: sprite and tint), a
    /// flat square of vanilla's colour for water and lava and else grey when
    /// the fluid has none.
    pub(crate) fluid_inputs: Vec<FluidStack>,
    pub(crate) fluid_outputs: Vec<FluidStack>,
    /// Generic extra input and output wells (up to `RecipeView::MAX_WELLS` each).
    pub(crate) extra_inputs: Vec<mod_api::RecipeWell>,
    pub(crate) extra_outputs: Vec<mod_api::RecipeWell>,
    /// A short line under the recipe (a cooking time), or "".
    pub(crate) note: String,
    /// The action button beside it: none, enabled, or shown greyed.
    pub(crate) action: Option<bool>,
}

impl From<mod_api::RecipeView> for NativeRecipeView {
    /// A recipe a mod shows through `RecipesClientHost::panel_recipes`, field for field.
    fn from(view: mod_api::RecipeView) -> Self {
        Self {
            layout: match view.layout {
                mod_api::RecipeLayout::Grid => NativeRecipeLayout::Grid,
                mod_api::RecipeLayout::Cooking => NativeRecipeLayout::Cooking,
                mod_api::RecipeLayout::Single => NativeRecipeLayout::Single,
                mod_api::RecipeLayout::Smithing => NativeRecipeLayout::Smithing,
                mod_api::RecipeLayout::Brewing => NativeRecipeLayout::Brewing,
            },
            width: view.width,
            height: view.height,
            slots: view.slots,
            results: (view.results.into_iter())
                .map(|r| NativeRecipeResult {
                    stacks: r.stacks,
                    chance: r.chance,
                })
                .collect(),
            fluid_inputs: view.fluid_inputs,
            fluid_outputs: view.fluid_outputs,
            extra_inputs: view.extra_inputs,
            extra_outputs: view.extra_outputs,
            note: view.note,
            action: view.action,
        }
    }
}
