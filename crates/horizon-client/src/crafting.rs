//! Crafting and cooking recipes from the pinned data pack: shaped patterns
//! (`ShapedRecipePattern.matches`), shapeless recipes (a bipartite match of
//! ingredients to stacks, as `StackedContents.canCraft`), the special and
//! transmuting crafting recipes (`CustomRecipe` and friends), and
//! furnace-type cooking lookups.
use crate::{
    Result,
    item_data::StackData,
    items::{ItemStack, Items},
    particles::{DYE_FIREWORK_COLORS, FireworkExplosion, FireworkShape},
};
use horizon_core::nbt::{JavaString, Tag};
use horizon_world::native_load_context::LoopContext;
use horizon_world::{component_patch::Patch, loot::PackOverlay};
mod snapshots;
pub use snapshots::{
    FireworkShapeIngredient, PotionIngredient, RecipeRule, RecipeSnapshot, RecipeTemplate,
    RecipeTrimPattern,
};
mod cooking;
mod dye_mix;
pub use dye_mix::apply_dyes;
mod ingredient;
pub mod mod_kinds;
pub mod mod_recipes;
pub mod native_hooks;
#[cfg(test)]
mod ragged_pattern_tests;
mod recipe_list;
#[cfg(test)]
mod registration_tests;
pub use recipe_list::RecipeList;
mod remainders;
mod repair_item;
#[path = "crafting/shapeless_matching.rs"]
mod shapeless_matching;
pub use ingredient::{Ingredient, IngredientData, Shape};
use serde_json::Value;
use shapeless_matching::matches_all;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::Arc,
};

/// `PlacementInfo`: the ingredients to find and, per recipe slot, the index
/// of its ingredient (`slotsToIngredientIndex`, -1 for an empty slot). Empty
/// when the recipe is impossible to place.
#[derive(Clone, Debug, Default)]
pub struct Placement {
    pub ingredients: Vec<Ingredient>,
    pub slots: Vec<i32>,
    /// A `ShapedRecipe`'s width and height (the others fill the grid).
    pub shaped: Option<(usize, usize)>,
}
impl Placement {
    /// `PlacementInfo.createFromOptionals` (and `create` with no empty slots).
    pub fn of(cells: Vec<Option<Ingredient>>, shaped: Option<(usize, usize)>) -> Self {
        let mut out = Self {
            shaped,
            ..Self::default()
        };
        for cell in cells {
            match cell {
                Some(i) if i.items.is_empty() => return Self::default(),
                Some(i) => {
                    out.slots.push(out.ingredients.len() as i32);
                    out.ingredients.push(i);
                }
                None => out.slots.push(-1),
            }
        }
        out
    }
    pub fn impossible(&self) -> bool {
        self.slots.is_empty()
    }
}
/// A recipe result: `ItemStackTemplate` (`id`, `count`, `components`), or a bare item id
/// (`ItemStackTemplate.CODEC` falls back to `Item.CODEC`), with the id optional for the
/// transmuting recipes that keep the input's item.
#[derive(Clone, Debug)]
pub struct Template {
    pub item: Option<Arc<str>>,
    pub count: u32,
    pub damage: u32,
    pub extra: Option<Arc<StackData>>,
    /// Result patch before decoding defaults, including explicit removals/zeroes.
    pub components: Option<Tag>,
}
/// `ItemStackTemplate.CODEC` count: absent means 1, present must be an
/// integer in `1..=99` (`ExtraCodecs.intRange(1, 99)`), else the recipe is
/// not loaded.
pub(crate) fn template_count(v: &Value) -> Option<u32> {
    match v.get("count") {
        None => Some(1),
        Some(c) => c
            .as_u64()
            .filter(|n| (1..=99).contains(n))
            .map(|n| n as u32),
    }
}
impl Template {
    pub(crate) fn parse(v: &Value) -> Option<Self> {
        let components = v
            .get("components")
            .map(crate::item_data::components_json_to_tag);
        let (damage, extra) = crate::item_data::decode_components(components.as_ref());
        Some(Self {
            item: horizon_world::loot::recipe_result_id(v).map(Arc::from),
            count: template_count(v)?,
            damage,
            extra,
            components,
        })
    }
    pub(crate) fn view(&self) -> crate::crafting::RecipeTemplate {
        crate::crafting::RecipeTemplate::new(
            self.item.as_deref().map(str::to_owned),
            self.count,
            self.components.clone(),
        )
    }
    /// `ItemStackTemplate.create`.
    pub fn create(&self) -> ItemStack {
        ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: self
                .item
                .clone()
                .unwrap_or_else(|| Arc::from("minecraft:air")),
            count: self.count,
            damage: self.damage,
            extra: self.extra.clone(),
        }
    }
    /// `TransmuteRecipe.createWithOriginalComponents`: the input's component
    /// patch on the result item, then the template's own components over it.
    pub(crate) fn over(&self, input: &ItemStack, extra_count: u32) -> ItemStack {
        let original = assembly_components(input);
        let result = self
            .components
            .clone()
            .unwrap_or_else(|| assembly_components(&self.create()));
        // ItemStackTemplate.apply: the second patch wins for each component;
        // a removal replaces a value rather than coexisting with it.
        let entries = |tag: Tag| match tag {
            Tag::Compound(map) => map
                .into_iter()
                .map(|(key, value)| {
                    let key = key.to_string_lossy();
                    match key.strip_prefix('!') {
                        Some(key) => (key.to_owned(), None),
                        None => (key.to_owned(), Some(value)),
                    }
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let patch = Patch::new(entries(original).into_iter().chain(entries(result)));
        let components = Tag::compound(patch.entries().iter().map(|(key, value)| match value {
            Some(value) => (JavaString::from(key.as_str()), value.clone()),
            None => (
                JavaString::from(format!("!{key}").as_str()),
                Tag::Compound(Default::default()),
            ),
        }));
        let (damage, extra) = crate::item_data::decode_components(Some(&components));
        let mut out = ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: self.item.clone().unwrap_or_else(|| input.item.clone()),
            count: self.count + extra_count,
            damage,
            extra,
        };
        if let Some(input) = input.data() {
            // Runtime-only stack bookkeeping is not a saved component patch.
            let data = out.data_mut();
            data.wire = input.wire.clone();
            data.bundle_selected = input.bundle_selected;
        }
        out.tidy();
        out
    }
}
/// Assembly also carries the transient map postprocess component; the saved
/// ItemStack codec deliberately omits it. Do not turn it into saved data.
fn assembly_components(stack: &ItemStack) -> Tag {
    let mut components = match crate::item_data::encode_components(stack) {
        Some(Tag::Compound(map)) => map,
        _ => Default::default(),
    };
    if let Some(postprocess) = stack.data().and_then(|d| d.map_post_processing) {
        components.insert(
            "minecraft:map_post_processing".into(),
            Tag::Int(i32::from(postprocess)),
        );
    }
    Tag::Compound(components)
}
/// A JSON recipe value as the NBT a component codec reads.
pub(crate) fn json_tag(v: &Value) -> Tag {
    crate::item_data::item_json_to_tag(v)
}
#[derive(Clone, Debug)]
pub enum Recipe {
    Shaped {
        width: usize,
        height: usize,
        cells: Vec<Option<Ingredient>>,
        result: Template,
    },
    Shapeless {
        ingredients: Vec<Ingredient>,
        result: Template,
    },
    /// The recipes with code of their own.
    Special(Special),
    /// A resolved owner and its opaque recipe value.
    Mod(mod_kinds::ModRecipe),
}
impl Recipe {
    /// `Recipe.isSpecial`: special recipes (e.g. firework rocket) are not
    /// in the recipe book. The transmuting, dye and imbue recipes are
    /// normal crafting recipes with book displays of their own
    /// (`Special::book_displays`), so they are not special either.
    pub fn is_special(&self) -> bool {
        match self {
            Recipe::Mod(_) => true,
            Recipe::Special(
                Special::Transmute { .. } | Special::Dye { .. } | Special::Imbue { .. },
            ) => false,
            Recipe::Special(_) => true,
            Recipe::Shaped { .. } | Recipe::Shapeless { .. } => false,
        }
    }
}
/// The custom and transmuting crafting recipes.
#[derive(Clone, Debug)]
pub enum Special {
    /// A patterned banner and a blank one of the same colour copy the patterns.
    BannerDuplicate {
        banner: Ingredient,
        result: Template,
    },
    /// A banner decorates an undecorated shield.
    ShieldDecoration {
        banner: Ingredient,
        target: Ingredient,
        result: Template,
    },
    /// `TransmuteRecipe`: one input, 1..8 materials; shulker box and bundle
    /// dyeing, map cloning.
    Transmute {
        input: Ingredient,
        material: Ingredient,
        min: usize,
        max: usize,
        add_count: bool,
        result: Template,
    },
    /// `DyeRecipe`: dyed armour.
    Dye {
        target: Ingredient,
        dye: Ingredient,
        result: Template,
    },
    /// `ImbueRecipe`: tipped arrows.
    Imbue {
        source: Ingredient,
        material: Ingredient,
        result: Template,
    },
    /// `BookCloningRecipe`.
    BookCloning {
        source: Ingredient,
        material: Ingredient,
        min: i32,
        max: i32,
        result: Template,
    },
    /// `FireworkRocketRecipe`.
    FireworkRocket {
        shell: Ingredient,
        fuel: Ingredient,
        star: Ingredient,
        result: Template,
    },
    /// `FireworkStarRecipe`.
    FireworkStar {
        dye: Ingredient,
        fuel: Ingredient,
        trail: Ingredient,
        twinkle: Ingredient,
        shapes: Vec<(FireworkShape, Ingredient)>,
        result: Template,
    },
    /// `FireworkStarFadeRecipe`.
    FireworkStarFade {
        dye: Ingredient,
        target: Ingredient,
        result: Template,
    },
    /// `MapExtendingRecipe`: a map ringed by paper, when its scale is under 4.
    MapExtending {
        map: Ingredient,
        material: Ingredient,
        result: Template,
    },
    /// `DecoratedPotRecipe`: four sherds or bricks.
    DecoratedPot {
        back: Ingredient,
        left: Ingredient,
        right: Ingredient,
        front: Ingredient,
        result: Template,
    },
    /// `RepairItemRecipe`: two damaged items of one kind.
    RepairItem,
}
impl Special {
    /// The ingredients this recipe tests against its grid.
    fn ingredients(&self) -> Vec<&Ingredient> {
        match self {
            Self::BannerDuplicate { banner, .. } => vec![banner],
            Self::ShieldDecoration { banner, target, .. } => vec![banner, target],
            Self::Transmute {
                input, material, ..
            } => vec![input, material],
            Self::Dye { target, dye, .. } => vec![target, dye],
            Self::Imbue {
                source, material, ..
            } => vec![source, material],
            Self::BookCloning {
                source, material, ..
            } => vec![source, material],
            Self::FireworkRocket {
                shell, fuel, star, ..
            } => vec![shell, fuel, star],
            Self::FireworkStar {
                dye,
                fuel,
                trail,
                twinkle,
                shapes,
                ..
            } => {
                let mut ingredients = vec![dye, fuel, trail, twinkle];
                ingredients.extend(shapes.iter().map(|(_, ingredient)| ingredient));
                ingredients
            }
            Self::FireworkStarFade { dye, target, .. } => vec![dye, target],
            Self::MapExtending { map, material, .. } => vec![map, material],
            Self::DecoratedPot {
                back,
                left,
                right,
                front,
                ..
            } => vec![back, left, right, front],
            Self::RepairItem => Vec::new(),
        }
    }
    /// The result template, for the recipes that name one.
    fn result(&self) -> Option<&Template> {
        match self {
            Self::BannerDuplicate { result, .. }
            | Self::ShieldDecoration { result, .. }
            | Self::Transmute { result, .. }
            | Self::Dye { result, .. }
            | Self::Imbue { result, .. }
            | Self::BookCloning { result, .. }
            | Self::FireworkRocket { result, .. }
            | Self::FireworkStar { result, .. }
            | Self::FireworkStarFade { result, .. }
            | Self::MapExtending { result, .. }
            | Self::DecoratedPot { result, .. } => Some(result),
            Self::RepairItem => None,
        }
    }
    /// A data projection of this parse; concrete outputs still use `craft`.
    fn rule(&self) -> crate::crafting::RecipeRule {
        use crate::crafting::RecipeRule as Rule;
        match self {
            Self::BannerDuplicate { banner, result } => Rule::BannerDuplicate {
                banner: banner.clone(),
                result: result.view(),
            },
            Self::ShieldDecoration {
                banner,
                target,
                result,
            } => Rule::ShieldDecoration {
                banner: banner.clone(),
                target: target.clone(),
                result: result.view(),
            },
            Self::Transmute {
                input,
                material,
                min,
                max,
                add_count,
                result,
            } => Rule::Transmute {
                input: input.clone(),
                material: material.clone(),
                min: *min,
                max: *max,
                add_count: *add_count,
                result: result.view(),
            },
            Self::Dye {
                target,
                dye,
                result,
            } => Rule::Dye {
                target: target.clone(),
                dye: dye.clone(),
                result: result.view(),
            },
            Self::Imbue {
                source,
                material,
                result,
            } => Rule::Imbue {
                source: source.clone(),
                material: material.clone(),
                result: result.view(),
            },
            Self::BookCloning {
                source,
                material,
                min,
                max,
                result,
            } => Rule::BookCloning {
                source: source.clone(),
                material: material.clone(),
                min: *min,
                max: *max,
                result: result.view(),
            },
            Self::FireworkRocket {
                shell,
                fuel,
                star,
                result,
            } => Rule::FireworkRocket {
                shell: shell.clone(),
                fuel: fuel.clone(),
                star: star.clone(),
                result: result.view(),
            },
            Self::FireworkStar {
                dye,
                fuel,
                trail,
                twinkle,
                shapes,
                result,
            } => Rule::FireworkStar {
                dye: dye.clone(),
                fuel: fuel.clone(),
                trail: trail.clone(),
                twinkle: twinkle.clone(),
                shapes: shapes
                    .iter()
                    .map(|(shape, ingredient)| {
                        crate::crafting::FireworkShapeIngredient::new(*shape, ingredient.clone())
                    })
                    .collect(),
                result: result.view(),
            },
            Self::FireworkStarFade {
                dye,
                target,
                result,
            } => Rule::FireworkStarFade {
                dye: dye.clone(),
                target: target.clone(),
                result: result.view(),
            },
            Self::MapExtending {
                map,
                material,
                result,
            } => Rule::MapExtending {
                map: map.clone(),
                material: material.clone(),
                result: result.view(),
            },
            Self::DecoratedPot {
                back,
                left,
                right,
                front,
                result,
            } => Rule::DecoratedPot {
                back: back.clone(),
                left: left.clone(),
                right: right.clone(),
                front: front.clone(),
                result: result.view(),
            },
            Self::RepairItem => Rule::RepairItem,
        }
    }
    /// The recipe-book displays of a learnable (non-custom) crafting recipe:
    /// its layout, its result as the button shows it, and every stack the
    /// result display cycles through when it is more than that one
    /// (`SlotDisplay.resolveForStacks`).
    pub fn book_displays(&self, items: &Items) -> Vec<BookDisplay> {
        use crate::recipe_book::Display;
        let first_of =
            |all: &Vec<ItemStack>, single: ItemStack| all.first().cloned().unwrap_or(single);
        let shown = |display, result, variants| BookDisplay {
            display,
            result,
            variants,
            stacks: Vec::new(),
        };
        match self {
            Self::Transmute {
                input,
                material,
                min,
                max,
                add_count,
                result,
            } => (*min..=*max)
                .map(|n| {
                    let mut ingredients = vec![input.clone()];
                    ingredients.extend(std::iter::repeat_n(material.clone(), n));
                    let mut made = result.create();
                    if *add_count {
                        made.count += n as u32;
                    }
                    // The result keeps the input's item: any item of the ingredient.
                    let all: Vec<ItemStack> = if result.item.is_none() {
                        input
                            .order
                            .iter()
                            .map(|item| {
                                let mut stack = made.clone();
                                stack.item = Arc::from(item.as_str());
                                stack
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    shown(Display::Shapeless(ingredients), first_of(&all, made), all)
                })
                .collect(),
            Self::Dye {
                target,
                dye,
                result,
            } => {
                // DyedSlotDemo: the targets cycle fastest, 16 stacks at most.
                let all = crate::recipe_book::dyed_recipe_preview(target, dye, result, items);
                vec![shown(
                    Display::Shapeless(vec![target.clone(), dye.clone()]),
                    first_of(&all, result.create()),
                    all,
                )]
            }
            Self::Imbue {
                source,
                material,
                result,
            } => {
                let cells = (0..9)
                    .map(|i| Some(if i == 4 { source } else { material }.clone()))
                    .collect();
                // Any potion's tipped arrow.
                let potions = |item: ItemStack| -> Vec<ItemStack> {
                    crate::brewing::all_potions()
                        .map(|p| item.clone().with_potion(&p.namespaced_id()))
                        .collect()
                };
                let all = potions(result.create());
                // The source ingredient is shown as a lingering potion of each kind.
                let lingering = source
                    .order
                    .iter()
                    .flat_map(|item| potions(ItemStack::new(item, 1)))
                    .collect();
                vec![BookDisplay {
                    stacks: vec![(4, lingering)],
                    ..shown(
                        Display::Shaped {
                            width: 3,
                            height: 3,
                            cells,
                        },
                        first_of(&all, result.create()),
                        all,
                    )
                }]
            }
            _ => Vec::new(),
        }
    }
}

/// Warns about item ids in a recipe's ingredients or result that the item registry does not
/// know. The recipe still loads for now: older recipes and test fixtures build against an
/// empty registry, so refusal waits until those fixtures register their items.
fn warn_unknown_recipe_items<'a>(
    name: &str,
    ingredients: impl IntoIterator<Item = &'a Ingredient>,
    result: Option<&'a str>,
    items: &Items,
) {
    let mut unknown: Vec<&'a str> = Vec::new();
    for ingredient in ingredients {
        unknown.extend(
            ingredient
                .items
                .iter()
                .map(String::as_str)
                .filter(|id| items.get(id).is_none()),
        );
    }
    if let Some(id) = result
        && items.get(id).is_none()
    {
        unknown.push(id);
    }
    if unknown.is_empty() {
        return;
    }
    unknown.sort_unstable();
    unknown.dedup();
    let plural = if unknown.len() == 1 { "" } else { "s" };
    log::warn!(
        "recipes: {name} names unknown item{plural}: {}",
        unknown.join(", ")
    );
}
/// One recipe-book display of a special recipe.
pub struct BookDisplay {
    pub display: crate::recipe_book::Display,
    /// The result as the button shows it (the first of `variants`).
    pub result: ItemStack,
    /// Every stack the result display cycles through; empty for one stack.
    pub variants: Vec<ItemStack>,
    /// Ingredients shown as other stacks than their items, by index in
    /// `Entry::requirements`.
    pub stacks: Vec<(usize, Vec<ItemStack>)>,
}
/// `CraftingInput`: the occupied bounding box of the grid.
pub struct Input<'a> {
    pub width: usize,
    pub height: usize,
    /// Position of the box in the grid.
    pub left: usize,
    pub top: usize,
    stride: usize,
    count: usize,
    grid: &'a [Option<ItemStack>],
}
impl<'a> Input<'a> {
    /// `CraftingInput.ofPositioned`; None for an empty grid.
    pub fn of(grid: &'a [Option<ItemStack>], size: usize) -> Option<Self> {
        Self::of_rect(grid, size, size, size)
    }
    /// `CraftingInput.ofPositioned` over a `width`x`height` region with row
    /// stride `stride`; None for an empty grid.
    pub fn of_rect(
        grid: &'a [Option<ItemStack>],
        stride: usize,
        width: usize,
        height: usize,
    ) -> Option<Self> {
        if stride == 0 || width == 0 || height == 0 || width > stride {
            return None;
        }
        let mut x0 = usize::MAX;
        let mut x1 = 0;
        let mut y0 = usize::MAX;
        let mut y1 = 0;
        let mut count = 0;
        for y in 0..height {
            let Some(row) = y.checked_mul(stride).filter(|&r| r < grid.len()) else {
                break;
            };
            let row_end = row.saturating_add(width).min(grid.len());
            for (x, cell) in grid[row..row_end].iter().enumerate() {
                if cell.is_some() {
                    x0 = x0.min(x);
                    x1 = x1.max(x);
                    y0 = y0.min(y);
                    y1 = y1.max(y);
                    count += 1;
                }
            }
        }
        if count == 0 {
            return None;
        }
        Some(Self {
            width: x1 - x0 + 1,
            height: y1 - y0 + 1,
            left: x0,
            top: y0,
            stride,
            count,
            grid,
        })
    }
    pub fn get(&self, x: usize, y: usize) -> Option<&'a ItemStack> {
        if x >= self.width || y >= self.height {
            return None;
        }
        self.grid
            .get((self.top + y) * self.stride + self.left + x)
            .and_then(Option::as_ref)
    }
    /// The non-empty stacks in slot order without allocating.
    pub fn iter_stacks(&self) -> impl Iterator<Item = &'a ItemStack> + '_ {
        (0..self.height).flat_map(move |y| {
            let row = (self.top + y) * self.stride + self.left;
            let end = row.saturating_add(self.width).min(self.grid.len());
            self.grid
                .get(row..end)
                .unwrap_or(&[])
                .iter()
                .filter_map(Option::as_ref)
        })
    }
    /// The non-empty stacks in slot order.
    pub fn stacks(&self) -> Vec<&'a ItemStack> {
        let mut out = Vec::with_capacity(self.count);
        out.extend(self.iter_stacks());
        out
    }
    pub fn count(&self) -> usize {
        self.count
    }
}
/// Non-empty stack references collected once per recipe lookup so shapeless
/// and special recipes share a slice without allocating per recipe.
enum InputStacks<'a> {
    Inline { buf: [&'a ItemStack; 9], len: usize },
    Heap(Vec<&'a ItemStack>),
}
impl<'a> InputStacks<'a> {
    fn from_input(input: &Input<'a>) -> Self {
        if input.count() <= 9 {
            let mut iter = input.iter_stacks();
            if let Some(first) = iter.next() {
                let mut buf = [first; 9];
                let mut len = 1;
                for stack in iter {
                    buf[len] = stack;
                    len += 1;
                }
                debug_assert_eq!(len, input.count());
                return Self::Inline { buf, len };
            }
            return Self::Heap(Vec::new());
        }
        Self::Heap(input.stacks())
    }
    fn as_slice(&self) -> &[&'a ItemStack] {
        match self {
            Self::Inline { buf, len } => &buf[..*len],
            Self::Heap(vec) => vec.as_slice(),
        }
    }
}
/// The tables recipes consult.
pub struct Context<'a> {
    recipes: &'a Recipes,
    context: &'a LoopContext,
    /// A filled map's scale, when its data is known.
    pub map_scale: &'a dyn Fn(i32) -> Option<u8>,
}
impl Context<'_> {
    fn facts(&self, stack: &ItemStack) -> Option<&crate::items::ItemInfo> {
        self.recipes.items.get(&stack.item)
    }
    /// `itemStack.get(DataComponents.DYE)` (`None` when absent or removed).
    fn dye(&self, stack: &ItemStack) -> Option<usize> {
        self.recipes.dye_color(stack).map(usize::from)
    }
    /// `ItemInstance.getMaxStackSize`. No context goes with it: what is made is the server's to
    /// say, and `item_stack_max_stack_size`, which it would ask, is for client menus only.
    fn max_stack(&self, stack: &ItemStack) -> u32 {
        crate::menu::stack_limit(None, self.facts(stack), stack)
    }
}
impl Special {
    /// `Recipe.matches`.
    fn matches(&self, ctx: &Context, input: &Input, stacks: &[&ItemStack]) -> bool {
        use crate::banner;
        match self {
            Self::BannerDuplicate { banner: ing, .. } => {
                if stacks.len() != 2 {
                    return false;
                }
                let mut color = None;
                let (mut target, mut source) = (false, false);
                for s in stacks {
                    let Some(this) =
                        banner::banner_color(&s.item).filter(|_| ing.test_in(ctx.context, s))
                    else {
                        return false;
                    };
                    match color {
                        None => color = Some(this),
                        Some(c) if c != this => return false,
                        _ => {}
                    }
                    let layers = banner::layers(s).len();
                    if layers > banner::MAX_LAYERS {
                        return false;
                    }
                    let seen = if layers > 0 { &mut source } else { &mut target };
                    if *seen {
                        return false;
                    }
                    *seen = true;
                }
                source && target
            }
            Self::ShieldDecoration {
                banner: ing,
                target: tgt,
                ..
            } => {
                if stacks.len() != 2 {
                    return false;
                }
                let (mut patterned, mut clear) = (false, false);
                for s in stacks {
                    if ing.test_in(ctx.context, s) && banner::banner_color(&s.item).is_some() {
                        if patterned {
                            return false;
                        }
                        patterned = true;
                    } else {
                        if !tgt.test_in(ctx.context, s) || clear || !banner::layers(s).is_empty() {
                            return false;
                        }
                        clear = true;
                    }
                }
                patterned && clear
            }
            Self::Transmute {
                input: base,
                material,
                min,
                max,
                add_count,
                result,
            } => {
                let n = stacks.len();
                if n < min + 1 || n > max + 1 {
                    return false;
                }
                let mut found: Option<&ItemStack> = None;
                let mut materials = 0;
                for s in stacks {
                    if base.test_in(ctx.context, s) {
                        if found.is_some() {
                            return false;
                        }
                        found = Some(s);
                    } else {
                        if !material.test_in(ctx.context, s) {
                            return false;
                        }
                        materials += 1;
                        if materials > *max {
                            return false;
                        }
                    }
                }
                let Some(found) = found else {
                    return false;
                };
                if materials < *min || materials > *max {
                    return false;
                }
                let count = if *add_count {
                    materials as u32 + result.count
                } else {
                    result.count
                };
                if count != 1 {
                    return true;
                }
                let made = result.over(found, 0);
                made.count <= ctx.max_stack(&made) && !made.same_item_same_components(found)
            }
            Self::Dye { target, dye, .. } => {
                if stacks.len() < 2 {
                    return false;
                }
                let (mut has_target, mut has_dyes) = (false, false);
                for s in stacks {
                    if target.test_in(ctx.context, s) {
                        if has_target {
                            return false;
                        }
                        has_target = true;
                    } else {
                        if !dye.test_in(ctx.context, s) || ctx.dye(s).is_none() {
                            return false;
                        }
                        has_dyes = true;
                    }
                }
                has_dyes && has_target
            }
            Self::Imbue {
                source, material, ..
            } => {
                if input.width != 3 || input.height != 3 || stacks.len() != 9 {
                    return false;
                }
                (0..3).all(|y| {
                    (0..3).all(|x| {
                        let ing = if x == 1 && y == 1 { source } else { material };
                        input.get(x, y).is_some_and(|s| ing.test_in(ctx.context, s))
                    })
                })
            }
            Self::BookCloning {
                source,
                material,
                min,
                max,
                ..
            } => {
                if stacks.len() < 2 {
                    return false;
                }
                let (mut has_material, mut has_source) = (false, false);
                for s in stacks {
                    if source.test_in(ctx.context, s) {
                        let Some(book) = s.data().and_then(|d| d.written.as_ref()) else {
                            return false;
                        };
                        let generation = i32::from(book.generation);
                        if generation < *min || generation > *max || has_source {
                            return false;
                        }
                        has_source = true;
                    } else {
                        if !material.test_in(ctx.context, s) {
                            return false;
                        }
                        has_material = true;
                    }
                }
                has_source && has_material
            }
            Self::FireworkRocket {
                shell, fuel, star, ..
            } => {
                if stacks.len() < 2 {
                    return false;
                }
                let mut has_shell = false;
                let mut fuels = 0;
                for s in stacks {
                    if shell.test_in(ctx.context, s) {
                        if has_shell {
                            return false;
                        }
                        has_shell = true;
                    } else if fuel.test_in(ctx.context, s) {
                        fuels += 1;
                        if fuels > 3 {
                            return false;
                        }
                    } else if !star.test_in(ctx.context, s) {
                        return false;
                    }
                }
                has_shell && fuels >= 1
            }
            Self::FireworkStar {
                dye,
                fuel,
                trail,
                twinkle,
                shapes,
                ..
            } => {
                if stacks.len() < 2 {
                    return false;
                }
                let (mut has_fuel, mut has_dye, mut has_shape) = (false, false, false);
                let (mut has_trail, mut has_twinkle) = (false, false);
                for s in stacks {
                    if twinkle.test_in(ctx.context, s) {
                        if has_twinkle {
                            return false;
                        }
                        has_twinkle = true;
                    } else if trail.test_in(ctx.context, s) {
                        if has_trail {
                            return false;
                        }
                        has_trail = true;
                    } else if fuel.test_in(ctx.context, s) {
                        if has_fuel {
                            return false;
                        }
                        has_fuel = true;
                    } else if dye.test_in(ctx.context, s) && ctx.dye(s).is_some() {
                        has_dye = true;
                    } else {
                        if !shapes.iter().any(|(_, ing)| ing.test_in(ctx.context, s)) || has_shape {
                            return false;
                        }
                        has_shape = true;
                    }
                }
                has_fuel && has_dye
            }
            Self::FireworkStarFade { dye, target, .. } => {
                if stacks.len() < 2 {
                    return false;
                }
                let (mut has_dye, mut has_target) = (false, false);
                for s in stacks {
                    if dye.test_in(ctx.context, s) && ctx.dye(s).is_some() {
                        has_dye = true;
                    } else {
                        if !target.test_in(ctx.context, s) || has_target {
                            return false;
                        }
                        has_target = true;
                    }
                }
                has_target && has_dye
            }
            Self::MapExtending { map, material, .. } => {
                if input.width != 3 || input.height != 3 || stacks.len() != 9 {
                    return false;
                }
                let ring = (0..3).all(|y| {
                    (0..3).all(|x| {
                        let ing = if x == 1 && y == 1 { map } else { material };
                        input.get(x, y).is_some_and(|s| ing.test_in(ctx.context, s))
                    })
                });
                if !ring {
                    return false;
                }
                stacks
                    .iter()
                    .find_map(|s| s.data().and_then(|d| d.map_id))
                    .and_then(|id| (ctx.map_scale)(id))
                    .is_some_and(|scale| scale < 4)
            }
            Self::DecoratedPot {
                back,
                left,
                right,
                front,
                ..
            } => {
                input.width == 3
                    && input.height == 3
                    && stacks.len() == 4
                    && input
                        .get(1, 0)
                        .is_some_and(|s| back.test_in(ctx.context, s))
                    && input
                        .get(0, 1)
                        .is_some_and(|s| left.test_in(ctx.context, s))
                    && input
                        .get(2, 1)
                        .is_some_and(|s| right.test_in(ctx.context, s))
                    && input
                        .get(1, 2)
                        .is_some_and(|s| front.test_in(ctx.context, s))
            }
            Self::RepairItem => repair_item::pair(ctx, stacks).is_some(),
        }
    }
    /// `Recipe.assemble`; None is the empty stack.
    fn assemble(&self, ctx: &Context, input: &Input, stacks: &[&ItemStack]) -> Option<ItemStack> {
        use crate::banner;
        let made = match self {
            Self::BannerDuplicate { result, .. } => {
                let source = stacks
                    .iter()
                    .find(|s| (1..=banner::MAX_LAYERS).contains(&banner::layers(s).len()))?;
                // TransmuteRecipe.createWithOriginalComponents: the source's components.
                result.over(source, 0)
            }
            Self::ShieldDecoration {
                banner: ing,
                target,
                result,
            } => {
                let (mut banner_stack, mut shield) = (None, None);
                for s in stacks {
                    if ing.test_in(ctx.context, s) && banner::banner_color(&s.item).is_some() {
                        banner_stack = Some(*s);
                    } else if target.test_in(ctx.context, s) {
                        shield = Some(*s);
                    }
                }
                let (banner_stack, shield) = (banner_stack?, shield?);
                let mut out = result.over(shield, 0);
                let data = out.data_mut();
                data.other.retain(|(key, _)| {
                    key != "!minecraft:base_color" && key != "!minecraft:banner_patterns"
                });
                data.banner_patterns = banner::layers(banner_stack).to_vec();
                data.base_color = banner::banner_color(&banner_stack.item).map(Arc::from);
                out
            }
            Self::Transmute {
                input: base,
                material,
                add_count,
                result,
                ..
            } => {
                if *add_count {
                    let mut materials = 0;
                    let mut found = None;
                    for s in stacks {
                        if base.test_in(ctx.context, s) {
                            found = Some(*s);
                        } else if material.test_in(ctx.context, s) {
                            materials += 1;
                        }
                    }
                    result.over(found?, materials)
                } else {
                    let s = stacks.iter().find(|s| base.test_in(ctx.context, s))?;
                    result.over(s, 0)
                }
            }
            Self::Dye {
                target,
                dye,
                result,
            } => {
                let mut dyes = Vec::new();
                let mut target_stack: Option<&ItemStack> = None;
                for s in stacks {
                    if target.test_in(ctx.context, s) {
                        if target_stack.is_some() {
                            return None;
                        }
                        target_stack = Some(s);
                    } else {
                        if !dye.test_in(ctx.context, s) {
                            return None;
                        }
                        // getOrDefault(DYE, WHITE)
                        dyes.push(ctx.dye(s).unwrap_or(0));
                    }
                }
                let target_stack = target_stack?;
                if dyes.is_empty() {
                    return None;
                }
                let current = target_stack.data().and_then(|d| d.dyed_color);
                let mut out = result.over(target_stack, 0);
                out.data_mut().dyed_color = Some(apply_dyes(current, &dyes));
                out
            }
            Self::Imbue { result, .. } => {
                let source = input.get(1, 1)?;
                let mut out = result.create();
                // ImbueRecipe copies the source's effective POTION_CONTENTS, including
                // absence, over the result template. No other source component follows it.
                let key = JavaString::from("minecraft:potion_contents");
                let removed = JavaString::from("!minecraft:potion_contents");
                let contents = crate::item_data::effective_components(
                    source,
                    ctx.recipes.prototypes.get(&*source.item),
                )
                .remove(&key);
                let mut patch = [match contents {
                    Some(value) => (key, value),
                    None => (removed, Tag::Compound(Default::default())),
                }]
                .into_iter()
                .collect();
                // Normalize only the replacement against the result's prototype.
                // Re-encoding the whole template would elide unrelated explicit
                // empty values using vanilla defaults, rather than loaded ones.
                if let Some(prototype) = ctx.recipes.prototypes.get(&*out.item) {
                    crate::item_data::prototype_patch(&mut patch, prototype);
                }
                let (_, extra) = crate::item_data::decode_components(Some(&Tag::Compound(patch)));
                let potion = extra.map_or_else(StackData::default, Arc::unwrap_or_clone);
                let data = out.data_mut();
                data.set_other(
                    "minecraft:potion_contents",
                    potion.other("minecraft:potion_contents").cloned(),
                );
                data.set_other(
                    "!minecraft:potion_contents",
                    potion.other("!minecraft:potion_contents").cloned(),
                );
                data.potion = potion.potion;
                data.potion_extra = potion.potion_extra;
                out
            }
            Self::BookCloning {
                source,
                material,
                result,
                ..
            } => {
                let mut copies = 0u32;
                let mut book: Option<&ItemStack> = None;
                for s in stacks {
                    if source.test_in(ctx.context, s)
                        && s.data().is_some_and(|d| d.written.is_some())
                    {
                        if book.is_some() {
                            return None;
                        }
                        book = Some(s);
                    } else {
                        if !material.test_in(ctx.context, s) {
                            return None;
                        }
                        copies += 1;
                    }
                }
                let book = book?;
                // count - 1 can be -1 when no material was seen; matches() ensures one.
                let mut out = result.over(book, copies.saturating_sub(1));
                if let Some(w) = out.data_mut().written.as_mut() {
                    w.generation += 1;
                }
                out
            }
            Self::FireworkRocket {
                fuel, star, result, ..
            } => {
                let mut explosions = Vec::new();
                let mut fuels = 0u8;
                for s in stacks {
                    if fuel.test_in(ctx.context, s) {
                        fuels += 1;
                    } else if star.test_in(ctx.context, s)
                        && let Some(e) = s.data().and_then(|d| d.firework_explosion.clone())
                    {
                        explosions.push(e);
                    }
                }
                let mut out = result.create();
                // A rocket's prototype is one flight and no explosions.
                if fuels != 1 || !explosions.is_empty() {
                    out.data_mut().fireworks = Some((fuels, explosions));
                }
                out
            }
            Self::FireworkStar {
                dye,
                trail,
                twinkle,
                shapes,
                result,
                ..
            } => {
                let mut shape = FireworkShape::SmallBall;
                let (mut has_twinkle, mut has_trail) = (false, false);
                let mut colors = Vec::new();
                for s in stacks {
                    if let Some((found, _)) =
                        shapes.iter().find(|(_, ing)| ing.test_in(ctx.context, s))
                    {
                        shape = *found;
                    } else if twinkle.test_in(ctx.context, s) {
                        has_twinkle = true;
                    } else if trail.test_in(ctx.context, s) {
                        has_trail = true;
                    } else if dye.test_in(ctx.context, s) {
                        colors.push(DYE_FIREWORK_COLORS[ctx.dye(s).unwrap_or(0)].1);
                    }
                }
                let mut out = result.create();
                out.data_mut().firework_explosion = Some(FireworkExplosion {
                    shape,
                    colors,
                    fade: Vec::new(),
                    trail: has_trail,
                    twinkle: has_twinkle,
                });
                out
            }
            Self::FireworkStarFade {
                dye,
                target,
                result,
            } => {
                let mut colors = Vec::new();
                let mut target_stack = None;
                for s in stacks {
                    if dye.test_in(ctx.context, s) {
                        colors.push(DYE_FIREWORK_COLORS[ctx.dye(s).unwrap_or(0)].1);
                    } else if target.test_in(ctx.context, s) {
                        target_stack = Some(*s);
                    }
                }
                let target_stack = target_stack?;
                if colors.is_empty() {
                    return None;
                }
                let mut out = result.over(target_stack, 0);
                let explosion = out.data_mut().firework_explosion.get_or_insert_default();
                explosion.fade = colors;
                out
            }
            Self::MapExtending { result, .. } => {
                let map = stacks
                    .iter()
                    .find(|s| s.data().is_some_and(|d| d.map_id.is_some()))?;
                let mut out = result.over(map, 0);
                out.data_mut().map_post_processing = Some(1);
                out
            }
            Self::DecoratedPot { result, .. } => {
                let side = |x, y| {
                    input.get(x, y).map(|s| ItemStack {
                        count: 1,
                        ..s.clone()
                    })
                };
                let mut out = result.create();
                let sides = [side(1, 0), side(0, 1), side(2, 1), side(1, 2)];
                if !crate::item_data::all_bricks(&sides) {
                    out.data_mut().pot_decorations = Some(Box::new(sides));
                }
                out
            }
            Self::RepairItem => repair_item::assemble(ctx, stacks)?,
        };
        let mut made = made;
        // The result is built with `set`, which keeps no value equal to the prototype.
        if let Some(prototype) = ctx.recipes.prototypes.get(&*made.item) {
            crate::item_data::drop_prototype_values(&mut made, prototype);
        }
        made.tidy();
        // ItemStackTemplate.validate (`ItemStack.validateStrict`): oversized
        // or broken (damage at max_damage) stacks become empty.
        let info = ctx.facts(&made);
        let max_damage = made.max_damage(info);
        let broken = max_damage > 0
            && made.effective_damage(info) >= max_damage
            && !made.carries_component(info, "minecraft:unbreakable");
        (made.count > 0 && made.count <= ctx.max_stack(&made) && !broken).then_some(made)
    }
}
#[derive(Clone, Debug)]
pub struct Cooking {
    /// The recipe's file name (its id without namespace).
    pub id: String,
    /// `category` (`food`, `blocks`, `misc`) and `group` of the recipe book.
    pub category: String,
    pub group: String,
    pub kind: String,
    pub ingredient: Ingredient,
    pub result: ItemStack,
    pub experience: f32,
    pub time: u32,
}
/// An item stack as a recipe's `result` names it (`ItemStackTemplate`); none
/// with no `id` or a count outside 1 to 99.
pub fn recipe_result(v: &Value) -> Option<ItemStack> {
    let template = Template::parse(v)?;
    template.item.is_some().then(|| template.create())
}
/// Recipe serializers registered by the engine for pinned vanilla and brewing data.
const VANILLA_RECIPE_SERIALIZERS: [&str; 22] = [
    "minecraft:blasting",
    "minecraft:brewing",
    "minecraft:campfire_cooking",
    "minecraft:crafting_decorated_pot",
    "minecraft:crafting_dye",
    "minecraft:crafting_imbue",
    "minecraft:crafting_shaped",
    "minecraft:crafting_shapeless",
    "minecraft:crafting_special_bannerduplicate",
    "minecraft:crafting_special_bookcloning",
    "minecraft:crafting_special_firework_rocket",
    "minecraft:crafting_special_firework_star",
    "minecraft:crafting_special_firework_star_fade",
    "minecraft:crafting_special_mapextending",
    "minecraft:crafting_special_repairitem",
    "minecraft:crafting_special_shielddecoration",
    "minecraft:crafting_transmute",
    "minecraft:smelting",
    "minecraft:smithing_transform",
    "minecraft:smithing_trim",
    "minecraft:smoking",
    "minecraft:stonecutting",
];

/// The sort key of vanilla's recipe registration order, which first-match
/// lookups (`RecipeManager.getRecipeFor`'s `findFirst`), the stonecutter's
/// list and the recipe book's display numbers all follow:
/// `ResourceManagerRegistryLoadTask` sorts the resource files by `Identifier`
/// (path, then namespace) and `RecipeMap` keeps that order. The file's path
/// ends in `.json`, so `prefix-early` sorts before `prefix`. `name` is a
/// table name (`oak_planks`) or a whole id.
pub fn registration_key(name: &str) -> (String, String) {
    let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
    (format!("{path}.json"), namespace.to_owned())
}
/// The type of a recipe the game doesn't craft itself: one outside `minecraft`.
fn custom_type(v: &Value) -> Option<&str> {
    v["type"]
        .as_str()
        .filter(|t| t.contains(':') && !t.starts_with("minecraft:"))
}
pub struct Recipes {
    /// Decoded read-only recipes, retained for their serializers when synchronizing.
    pub mod_read_only: Vec<(String, mod_kinds::ModRecipe)>,
    mod_crafting: bool,
    pub crafting: RecipeList<(String, Recipe)>,
    pub cooking: RecipeList<Cooking>,
    /// Every effective recipe's file, by recipe type (`minecraft:smelting`,
    /// `mymod:crusher`), in file order: data packs merged, load conditions held.
    pub by_type: HashMap<String, std::sync::Arc<[crate::crafting::RecipeSnapshot]>>,
    /// `category` and `group` of each crafting recipe, by file name.
    pub meta: HashMap<String, (String, String)>,
    // Pin the two immutable tables from this load, without retaining unrelated
    // loot, tags or registries. A later load can publish its own generation.
    items: Arc<HashMap<Arc<str>, crate::items::ItemInfo>>,
    dye_items: [Vec<Arc<str>>; 16],
    prototypes: Arc<crate::item_data::ItemPrototypes>,
    /// The `#minecraft:curse` enchantments.
    curses: HashSet<String>,
    /// The first cooking recipe of each kind taking each item, built at the
    /// first lookup (furnaces look theirs up every tick).
    cook_index: std::sync::OnceLock<CookIndex>,
    /// What mods added to the recipe property sets this load (`property_set`).
    property_additions: PropertyAdditions,
}
type CookIndex = HashMap<String, crate::fast_hash::FxHashMap<String, Vec<usize>>>;
/// `MinMaxBounds.Ints` as (min, max) with the given defaults.
/// `TransmuteRecipe`'s `material_count` as the recipe parser reads it: a
/// number is exact, an object's missing ends are 1 and 8, both kept in 1..8.
pub(crate) fn transmute_material_bounds(material_count: Option<&Value>) -> (usize, usize) {
    let (min, max) = bounds(material_count, (1, 1), (1, 8));
    (min.clamp(1, 8) as usize, max.clamp(1, 8) as usize)
}
fn bounds(v: Option<&Value>, default: (i64, i64), open: (i64, i64)) -> (i64, i64) {
    match v {
        Some(Value::Number(n)) => {
            let n = n.as_i64().unwrap_or(default.0);
            (n, n)
        }
        Some(o @ Value::Object(_)) => (
            o["min"].as_i64().unwrap_or(open.0),
            o["max"].as_i64().unwrap_or(open.1),
        ),
        _ => default,
    }
}
/// `Util.isSymmetrical` is not needed: both orientations are tried.
/// `ShapedRecipePattern.shrink`: the pattern without empty border rows and columns.
/// Why `ShapedRecipePattern.Data`'s codec refuses `pattern`, if it does: more than three
/// rows, a row wider than three, or rows of different widths ([`shrink`] reads them as a
/// rectangle).
fn pattern_error(pattern: &[Vec<char>]) -> Option<&'static str> {
    // Java's `String.length()`: UTF-16 units, so a symbol outside the BMP counts as two.
    let width = |row: &Vec<char>| row.iter().map(|c| c.len_utf16()).sum::<usize>();
    if pattern.len() > 3 {
        return Some("Invalid pattern: too many rows, 3 is maximum");
    }
    let Some(first) = pattern.first() else {
        return Some("Invalid pattern: empty pattern not allowed");
    };
    let first = width(first);
    // Row by row, as vanilla checks: the first row at fault decides the message.
    for row in pattern {
        if width(row) > 3 {
            return Some("Invalid pattern: too many columns, 3 is maximum");
        }
        if width(row) != first {
            return Some("Invalid pattern: each row must be the same width");
        }
    }
    None
}
fn shrink(pattern: &[Vec<char>]) -> Vec<Vec<char>> {
    let rows: Vec<&Vec<char>> = pattern
        .iter()
        .skip_while(|r| r.iter().all(|c| *c == ' '))
        .collect();
    let mut rows: Vec<Vec<char>> = rows.into_iter().cloned().collect();
    while rows.last().is_some_and(|r| r.iter().all(|c| *c == ' ')) {
        rows.pop();
    }
    let left = rows
        .iter()
        .filter_map(|r| r.iter().position(|c| *c != ' '))
        .min();
    let right = rows
        .iter()
        .filter_map(|r| r.iter().rposition(|c| *c != ' '))
        .max();
    match (left, right) {
        (Some(l), Some(r)) => rows.iter().map(|row| row[l..=r].to_vec()).collect(),
        _ => Vec::new(),
    }
}
pub use horizon_items::recipe_sources::qualified;

/// The keys of a minecraft-typed recipe that hold an ingredient: one entry
/// or a list, what `Recipes`, the station tables and the network copy read.
pub(crate) const INGREDIENT_KEYS: [&str; 23] = [
    "ingredient",
    "ingredients",
    "base",
    "addition",
    "template",
    "input",
    "reagent",
    "banner",
    "target",
    "material",
    "dye",
    "source",
    "shell",
    "fuel",
    "star",
    "trail",
    "twinkle",
    "map",
    "back",
    "left",
    "right",
    "front",
    "item",
];
/// The keys whose values are a map of ingredients: a shaped recipe's symbols,
/// a firework star's shapes.
pub(crate) const INGREDIENT_MAPS: [&str; 2] = ["key", "shapes"];

/// One recipe file after its load's ingredient pass.
pub struct ResolvedRecipe {
    /// The id as `recipe_sources::sources` names it.
    pub name: String,
    /// The file as written: what mods and clients see.
    pub file: Arc<Value>,
    /// The file with the `ingredient` hook's answers in place, for the tables
    /// to parse. The file itself when it names no mod kind.
    pub resolved: Arc<Value>,
}

/// The recipes one load reads, each mod ingredient resolved exactly once
/// (`Ingredient::resolve`): the tables and the network copy of a server load
/// all read this, so the `ingredient` hook hears each occurrence once per load.
#[derive(Default)]
pub struct ResolvedSources {
    pub recipes: Vec<ResolvedRecipe>,
    /// File errors travel with the successful sources until their item holders
    /// can be bound against the owning generation's catalog.
    pub(crate) errors: Vec<String>,
    // Both tables use the items of this owning load. Parse station rules once,
    // whether the crafting projection or the station tables are built first.
    stations: std::sync::OnceLock<Vec<Option<crate::stations::ParsedStationRecipe>>>,
    /// What mods added to the recipe property sets, asked once per load.
    pub property_additions: PropertyAdditions,
}
/// The items mods added to the recipe property sets
/// (`RecipeManager.RECIPE_PROPERTY_SETS`) in one load, by set key without
/// its `minecraft:` prefix (`furnace_input`). The one answer every reader of
/// the sets takes: the cooking, station and brewing acceptance and the
/// network copy.
#[derive(Clone, Debug, Default)]
pub struct PropertyAdditions(HashMap<String, HashSet<String>>);
#[cfg(test)]
#[path = "crafting/property_sets_tests.rs"]
mod property_sets_tests;
impl PropertyAdditions {
    /// Asks the `recipe_property_sets` hook once. An unknown set key and an
    /// item that is air are logged and skipped.
    fn ask(context: &horizon_world::native_load_context::LoadContext) -> Self {
        let mut asked = Vec::new();
        native_hooks::native_recipe_property_sets(context, &mut asked);
        let mut sets = HashMap::<String, HashSet<String>>::new();
        for addition in asked {
            let key = addition
                .set
                .strip_prefix("minecraft:")
                .unwrap_or(&addition.set);
            if !key.contains(':')
                && !crate::lan::recipes::PROPERTY_SETS
                    .iter()
                    .any(|(set, ..)| *set == key)
            {
                log::warn!("recipe_property_sets: unknown set {}", addition.set);
                continue;
            }
            let set = sets.entry(key.to_owned()).or_default();
            for item in addition.items {
                if item == "minecraft:air" {
                    log::warn!("recipe_property_sets: air skipped in {key}");
                } else {
                    set.insert(item);
                }
            }
        }
        Self(sets)
    }
    /// The items mods added to the set `key` (`furnace_input`).
    pub fn get(&self, key: &str) -> Option<&HashSet<String>> {
        self.0.get(key)
    }
    /// Custom sets, with fully qualified keys. Vanilla additions are read by
    /// their owning recipe projections instead.
    pub fn custom(&self) -> impl Iterator<Item = (&str, &HashSet<String>)> {
        self.0
            .iter()
            .filter(|(key, _)| key.contains(':'))
            .map(|(key, items)| (key.as_str(), items))
    }
    /// Whether a mod added `item` to the set `key`.
    pub fn adds(&self, key: &str, item: &str) -> bool {
        self.get(key).is_some_and(|set| set.contains(item))
    }
}
fn check_recipe_types<'a>(
    entries: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
) -> Result<Vec<Option<mod_kinds::Reading>>> {
    let mut readings = Vec::new();
    let mut errors = Vec::new();
    for (name, serializer) in entries {
        match serializer {
            Some(serializer) => match mod_kinds::recipe_type(name, serializer) {
                Ok(reading) => readings.push(Some(reading)),
                Err(err) => errors.push(err),
            },
            None => readings.push(None),
        }
    }
    if errors.is_empty() {
        Ok(readings)
    } else {
        Err(errors.join("\n").into())
    }
}

impl ResolvedSources {
    pub(crate) fn station_recipes(
        &self,
        items: &Items,
    ) -> &[Option<crate::stations::ParsedStationRecipe>] {
        self.stations.get_or_init(|| {
            self.recipes
                .iter()
                .map(|recipe| {
                    crate::stations::ParsedStationRecipe::parse(
                        qualified(&recipe.name),
                        &recipe.resolved,
                        items,
                    )
                })
                .collect()
        })
    }
    /// The recipes under `root` and `overlay`, resolved for `context`'s load.
    /// The pass's context carries the same resources' fluid tags, for the
    /// ingredient hooks' fluid ingredients.
    pub fn load(
        root: &Path,
        overlay: &PackOverlay,
        context: &horizon_world::native_load_context::LoadContext,
    ) -> Result<Self> {
        Self::load_checked(root, overlay, context, Default::default())
    }

    /// Initial load reuses the mod recipes already read and checked for this overlay.
    pub fn load_checked(
        root: &Path,
        overlay: &PackOverlay,
        context: &horizon_world::native_load_context::LoadContext,
        checked: horizon_items::recipe_sources::CheckedRecipes,
    ) -> Result<Self> {
        let context = context.with_fluid_tags(horizon_items::items::fluid_tag_list(root, overlay)?);
        let mut errors = Vec::new();
        let mut files = horizon_items::recipe_sources::collect_checked_as(
            root,
            overlay,
            &mut errors,
            checked,
            shared_file,
        )?;
        files.retain(|(name, file)| {
            let Some(kind) = file["type"].as_str() else {
                errors.push(format!(
                    "recipe {}: missing serializer type",
                    horizon_items::recipe_sources::source_path(name)
                ));
                return false;
            };
            if let Err(error) = mod_kinds::recipe_type(name, kind) {
                errors.push(error);
                return false;
            }
            true
        });
        Self::resolve_checked(files, &context, errors)
    }
    /// `load`, an unreadable recipe folder leaving no recipes.
    pub fn load_or_empty(
        root: &Path,
        overlay: &PackOverlay,
        context: &horizon_world::native_load_context::LoadContext,
    ) -> Self {
        Self::load(root, overlay, context).unwrap_or_else(|e| {
            log::warn!("recipes: could not load recipe sources: {e}");
            Self::default()
        })
    }
    /// `sources` (`recipe_sources::sources`' shape), the hook asked once for
    /// each mod ingredient in the recipes the loader parses (minecraft's own
    /// types; a mod's recipe types are its own to read).
    pub fn resolve(
        sources: Vec<(String, Value)>,
        context: &horizon_world::native_load_context::LoadContext,
    ) -> Result<Self> {
        check_recipe_types(
            sources
                .iter()
                .map(|(name, file)| (name.as_str(), file["type"].as_str())),
        )?;
        let sources = sources
            .into_iter()
            .map(|(name, file)| (name, shared_file(file)))
            .collect();
        Self::resolve_checked(sources, context, Vec::new())
    }

    fn resolve_checked(
        mut sources: Vec<(String, Arc<Value>)>,
        context: &horizon_world::native_load_context::LoadContext,
        errors: Vec<String>,
    ) -> Result<Self> {
        // Every consumer keeps vanilla's resource-file registration order.
        sources.sort_by_cached_key(|(name, _)| registration_key(name));
        let listened = mod_api::__private::listened(mod_api::HookId::Ingredient);
        let recipes = sources
            .into_iter()
            .filter_map(|(name, file)| {
                let mut resolved = (*file).clone();
                let parsed_here = resolved["type"]
                    .as_str()
                    .is_some_and(|t| t.starts_with("minecraft:"));
                // Answers a file carries are forgeries; an unlisted slot
                // would otherwise keep one.
                let mut changed = Ingredient::forget_answers(&mut resolved);
                if parsed_here {
                    for key in INGREDIENT_KEYS {
                        if let Some(slot) = resolved.get_mut(key) {
                            changed |= Ingredient::resolve(slot, context);
                        }
                    }
                    for key in INGREDIENT_MAPS {
                        for slot in resolved
                            .get_mut(key)
                            .and_then(Value::as_object_mut)
                            .into_iter()
                            .flat_map(|map| map.values_mut())
                        {
                            changed |= Ingredient::resolve(slot, context);
                        }
                    }
                }
                if parsed_here {
                    let kinds: Vec<_> = INGREDIENT_KEYS
                        .iter()
                        .filter_map(|key| resolved.get(*key))
                        .chain(
                            INGREDIENT_MAPS
                                .iter()
                                .filter_map(|key| resolved.get(*key)?.as_object())
                                .flat_map(|map| map.values()),
                        )
                        .flat_map(Ingredient::custom_kinds)
                        .collect();
                    if !listened && let Some((kind, _)) = kinds.first() {
                        // No mod answers the `ingredient` hook: the kind is
                        // unregistered, and the whole file fails.
                        log::error!(
                            "recipes: {name} refused: ingredient kind {kind} is not registered by any mod"
                        );
                        return None;
                    }
                    for (kind, _) in kinds.iter().filter(|(_, empty)| *empty) {
                        log::warn!(
                            "recipes: {name}: ingredient kind {kind} matched no items; the recipe cannot be placed"
                        );
                    }
                }
                let resolved = if changed {
                    Arc::new(resolved)
                } else {
                    Arc::clone(&file)
                };
                Some(ResolvedRecipe {
                    name,
                    file,
                    resolved,
                })
            })
            .collect();
        Ok(Self {
            recipes,
            errors,
            property_additions: PropertyAdditions::ask(context),
            ..Self::default()
        })
    }
}

/// The window, server and a reload can all hold different versions of one
/// recipe. Index by content so a changed file doesn't displace a live version.
/// A hash can match several files (for example, 0.0 and -0.0). Check each one.
fn shared_file(file: Value) -> Arc<Value> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    type Candidates = Vec<std::sync::Weak<Value>>;
    static FILES: std::sync::Mutex<BTreeMap<u64, Candidates>> =
        std::sync::Mutex::new(BTreeMap::new());
    let mut hash = DefaultHasher::new();
    file.hash(&mut hash);
    let key = hash.finish();
    let mut files = FILES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(held) = files
        .get(&key)
        .into_iter()
        .flatten()
        .filter_map(std::sync::Weak::upgrade)
        .find(|held| same_file(held, &file))
    {
        return held;
    }
    let file = Arc::new(file);
    // Periodically retire entries whose last load has gone away.
    if files.len().is_power_of_two() {
        files.retain(|_, candidates| {
            candidates.retain(|held| held.strong_count() > 0);
            !candidates.is_empty()
        });
    }
    let candidates = files.entry(key).or_insert_with(|| Vec::with_capacity(1));
    candidates.retain(|held| held.strong_count() > 0);
    candidates.push(Arc::downgrade(&file));
    file
}

/// `==`, but telling `0.0` from `-0.0`, which some components refuse.
fn same_file(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let sign = |n: &serde_json::Number| n.as_f64().map(f64::is_sign_negative);
            x == y && sign(x) == sign(y)
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_file(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|((k, x), (l, y))| k == l && same_file(x, y))
        }
        _ => a == b,
    }
}

/// Who crafts in a grid being matched, as `crafting_recipe_choice` is told: the player whose
/// grid it is (an inventory's, a crafting table's, a mod's crafting menu's), or the crafter
/// block that crafts on its own. Neither for a lookup made on nobody's behalf (`RecipesHost`,
/// a sheep's dye mix).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Crafter {
    pub player: Option<u128>,
    pub block: Option<[i32; 3]>,
}

impl Crafter {
    pub const NOBODY: Self = Self {
        player: None,
        block: None,
    };
    pub fn player(player: Option<u128>) -> Self {
        Self {
            player,
            block: None,
        }
    }
    pub fn block(pos: [i32; 3]) -> Self {
        Self {
            player: None,
            block: Some(pos),
        }
    }
}

impl Recipes {
    pub fn empty() -> Self {
        Self {
            mod_read_only: Vec::new(),
            mod_crafting: false,
            crafting: Vec::new().into(),
            cooking: Vec::new().into(),
            by_type: HashMap::new(),
            meta: HashMap::new(),
            items: Default::default(),
            dye_items: Default::default(),
            prototypes: Default::default(),
            curses: HashSet::new(),
            cook_index: std::sync::OnceLock::new(),
            property_additions: PropertyAdditions::default(),
        }
    }

    /// `RecipeManager.byKey`: look up a crafting recipe by its id name.
    pub fn recipe(&self, name: &str) -> Option<&Recipe> {
        self.crafting.hinted(name).map(|(_, recipe)| recipe)
    }

    pub fn load(
        root: &Path,
        items: &Items,
        overlay: &PackOverlay,
        context: &horizon_world::native_load_context::LoadContext,
    ) -> Result<Self> {
        let sources = ResolvedSources::load(root, overlay, context)?;
        Self::from_resolved(root, items, overlay, &sources)
    }
    /// The tables from condition-selected recipe sources (recipe_sources::sources' shape).
    /// The owning source load or server has already decided conditions; resolve ingredients here.
    pub fn from_sources(
        root: &Path,
        items: &Items,
        overlay: &PackOverlay,
        sources: Vec<(String, Value)>,
        context: &horizon_world::native_load_context::LoadContext,
    ) -> Result<Self> {
        // A remote client's projection can contain items it doesn't own.
        // Only a registry load binds the server's item holders.
        Self::build(
            root,
            items,
            overlay,
            &ResolvedSources::resolve(sources, context)?,
            false,
        )
    }
    /// The tables from the condition-selected recipes of one owning load. An unknown serializer
    /// vanilla's or an installed code mod's namespace claims refuses the generation, as that code
    /// was to register it; a carried content mod's own type remains unread.
    /// root and overlay give the enchantment tags the tables keep.
    pub fn from_resolved(
        root: &Path,
        items: &Items,
        overlay: &PackOverlay,
        sources: &ResolvedSources,
    ) -> Result<Self> {
        Self::build(root, items, overlay, sources, true)
    }

    fn build(
        root: &Path,
        items: &Items,
        overlay: &PackOverlay,
        sources: &ResolvedSources,
        bind: bool,
    ) -> Result<Self> {
        let mut errors = sources.errors.clone();
        let readings = check_recipe_types(
            sources
                .recipes
                .iter()
                .map(|recipe| (recipe.name.as_str(), recipe.file["type"].as_str())),
        )?;
        let mut mod_read_only = Vec::new();
        let mut crafting = Vec::new();
        let mut cooking = Vec::new();
        let mut by_type: HashMap<String, Vec<crate::crafting::RecipeSnapshot>> = HashMap::new();
        let mut meta = HashMap::new();
        // String references are pure within this load. Keep the source spelling
        // (including #) and never pool objects with occurrence-specific hooks.
        let mut references = HashMap::<String, Ingredient>::new();
        let mut parse_cell = |value: &Value| {
            let Some(key) = value.as_str() else {
                return Ingredient::parse(value, items);
            };
            if let Some(found) = references.get(key) {
                return Some(found.clone());
            }
            let ingredient = Ingredient::parse(value, items)?;
            if !ingredient.order.is_empty() {
                references.insert(key.to_owned(), ingredient.clone());
            }
            Some(ingredient)
        };
        for (
            (
                ResolvedRecipe {
                    name,
                    file: json,
                    resolved,
                },
                station,
            ),
            reading,
        ) in sources
            .recipes
            .iter()
            .zip(sources.station_recipes(items))
            .zip(readings)
        {
            let mut entry = None;
            if let (Some(serializer), Some(reading)) = (json["type"].as_str(), reading) {
                let id = if name.contains(':') {
                    name.clone()
                } else {
                    format!("minecraft:{name}")
                };
                match reading {
                    mod_kinds::Reading::Type(kind) => {
                        entry = Some(crate::crafting::RecipeSnapshot::new(id, kind, json.clone()));
                    }
                    mod_kinds::Reading::Unread => {
                        // A carried content mod's own type: no mod here reads
                        // it, so the file is skipped whole.
                        log::error!(
                            "recipes: {id} skipped: recipe serializer {serializer} is not registered by any mod"
                        );
                        continue;
                    }
                }
            }
            if custom_type(json).is_some() {
                if let Some(recipe) = mod_kinds::decode(name, json)
                    && let Some(entry) = entry
                {
                    if entry.kind == "minecraft:crafting" {
                        crafting.push((name.clone(), Recipe::Mod(recipe)));
                    } else {
                        mod_read_only.push((name.clone(), recipe));
                    }
                    by_type.entry(entry.kind.clone()).or_default().push(entry);
                }
                continue;
            }
            if bind {
                if let Err(error) = Ingredient::validate_recipe(resolved, items, name) {
                    errors.push(error);
                    continue;
                }
            } else if let Err(error) = Ingredient::validate_projection(resolved, items) {
                log::warn!("recipe {name} rejected: {error}");
                continue;
            }
            let v = &**resolved;
            let text = |k: &str| v[k].as_str().unwrap_or("").to_owned();
            meta.insert(name.clone(), (text("category"), text("group")));
            let ing = |k: &str| Ingredient::parse(&v[k], items);
            let result = || Template::parse(&v["result"]);
            let special = |recipe: Option<Special>| recipe.map(Recipe::Special);
            let cooked = cooking.len();
            let mut parsed_by_game = true;
            let parsed: Option<Recipe> = match v["type"].as_str().unwrap_or("") {
                "minecraft:crafting_shaped" => {
                    let pattern: Vec<Vec<char>> = v["pattern"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|r| r.as_str().map(|s| s.chars().collect()))
                        .collect();
                    // `ShapedRecipePattern.Data`'s codec: one to three rows, all one width of at
                    // most three. Report each refused pattern with its source.
                    if let Some(why) = pattern_error(&pattern) {
                        if bind {
                            errors.push(format!(
                                "recipe {}: {why}",
                                horizon_items::recipe_sources::source_path(name)
                            ));
                        } else {
                            log::error!("recipes: {name} skipped: {why}");
                        }
                        continue;
                    }
                    let pattern = shrink(&pattern);
                    let height = pattern.len();
                    let width = pattern.first().map_or(0, Vec::len);
                    let mut cells = Vec::with_capacity(width * height);
                    let mut ok = height > 0;
                    for row in &pattern {
                        for c in row {
                            if *c == ' ' {
                                cells.push(None);
                            } else {
                                match parse_cell(&v["key"][c.to_string()]) {
                                    Some(i) => cells.push(Some(i)),
                                    None => ok = false,
                                }
                            }
                        }
                    }
                    match (ok, result()) {
                        (true, Some(result)) => Some(Recipe::Shaped {
                            width,
                            height,
                            cells,
                            result,
                        }),
                        _ => None,
                    }
                }
                "minecraft:crafting_shapeless" => {
                    let ingredients: Option<Vec<_>> = v["ingredients"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(&mut parse_cell)
                        .collect();
                    match (ingredients, result()) {
                        (Some(ingredients), Some(result)) => Some(Recipe::Shapeless {
                            ingredients,
                            result,
                        }),
                        _ => None,
                    }
                }
                "minecraft:crafting_special_bannerduplicate" => special(
                    ing("banner")
                        .zip(result())
                        .map(|(banner, result)| Special::BannerDuplicate { banner, result }),
                ),
                "minecraft:crafting_special_shielddecoration" => {
                    special(ing("banner").zip(ing("target")).zip(result()).map(
                        |((banner, target), result)| Special::ShieldDecoration {
                            banner,
                            target,
                            result,
                        },
                    ))
                }
                "minecraft:crafting_transmute" => special((|| {
                    let (min, max) = transmute_material_bounds(v.get("material_count"));
                    Some(Special::Transmute {
                        input: ing("input")?,
                        material: ing("material")?,
                        min,
                        max,
                        add_count: v["add_material_count_to_result"].as_bool().unwrap_or(false),
                        result: result()?,
                    })
                })()),
                "minecraft:crafting_dye" => special((|| {
                    Some(Special::Dye {
                        target: ing("target")?,
                        dye: ing("dye")?,
                        result: result()?,
                    })
                })()),
                "minecraft:crafting_imbue" => special((|| {
                    Some(Special::Imbue {
                        source: ing("source")?,
                        material: ing("material")?,
                        result: result()?,
                    })
                })()),
                "minecraft:crafting_special_bookcloning" => special((|| {
                    let (min, max) = bounds(v.get("allowed_generations"), (0, 1), (0, 2));
                    Some(Special::BookCloning {
                        source: ing("source")?,
                        material: ing("material")?,
                        min: min as i32,
                        max: max as i32,
                        result: result()?,
                    })
                })()),
                "minecraft:crafting_special_firework_rocket" => special((|| {
                    Some(Special::FireworkRocket {
                        shell: ing("shell")?,
                        fuel: ing("fuel")?,
                        star: ing("star")?,
                        result: result()?,
                    })
                })()),
                "minecraft:crafting_special_firework_star" => special((|| {
                    let mut shapes = Vec::new();
                    for (shape, value) in v["shapes"].as_object()? {
                        shapes.push((
                            FireworkShape::from_name(shape),
                            Ingredient::parse(value, items)?,
                        ));
                    }
                    Some(Special::FireworkStar {
                        dye: ing("dye")?,
                        fuel: ing("fuel")?,
                        trail: ing("trail")?,
                        twinkle: ing("twinkle")?,
                        shapes,
                        result: result()?,
                    })
                })()),
                "minecraft:crafting_special_firework_star_fade" => special((|| {
                    Some(Special::FireworkStarFade {
                        dye: ing("dye")?,
                        target: ing("target")?,
                        result: result()?,
                    })
                })()),
                "minecraft:crafting_special_mapextending" => special((|| {
                    Some(Special::MapExtending {
                        map: ing("map")?,
                        material: ing("material")?,
                        result: result()?,
                    })
                })()),
                "minecraft:crafting_decorated_pot" => special((|| {
                    Some(Special::DecoratedPot {
                        back: ing("back")?,
                        left: ing("left")?,
                        right: ing("right")?,
                        front: ing("front")?,
                        result: result()?,
                    })
                })()),
                "minecraft:crafting_special_repairitem" => special(Some(Special::RepairItem)),
                kind @ ("minecraft:smelting"
                | "minecraft:blasting"
                | "minecraft:smoking"
                | "minecraft:campfire_cooking") => {
                    if let (Some(ingredient), Some(result)) = (ing("ingredient"), result()) {
                        cooking.push(Cooking {
                            id: name.clone(),
                            category: text("category"),
                            group: text("group"),
                            kind: kind.to_owned(),
                            ingredient,
                            result: result.create(),
                            experience: v["experience"].as_f64().unwrap_or(0.0) as f32,
                            time: v["cookingtime"].as_u64().unwrap_or(200) as u32,
                        });
                    }
                    None
                }
                "minecraft:stonecutting"
                | "minecraft:smithing_transform"
                | "minecraft:smithing_trim"
                | "minecraft:brewing" => None,
                _ => {
                    parsed_by_game = false;
                    None
                }
            };
            // `recipes_of_type` lists what the game parsed (a recipe it drops
            // is not in force), typed from that one parse; a type it doesn't
            // parse keeps only its file.
            if let Some(mut entry) = entry {
                entry.group = text("group");
                match (&parsed, cooking.get(cooked)) {
                    (Some(Recipe::Shaped { cells, result, .. }), _) => {
                        entry.ingredients = cells.iter().flatten().cloned().collect();
                        entry.results = vec![result.create()];
                    }
                    (
                        Some(Recipe::Shapeless {
                            ingredients,
                            result,
                        }),
                        _,
                    ) => {
                        entry.ingredients = ingredients.clone();
                        entry.results = vec![result.create()];
                    }
                    (Some(Recipe::Special(special)), _) => {
                        entry.rule = Some(special.rule());
                    }
                    (_, Some(cook)) => {
                        entry.ingredients = vec![cook.ingredient.clone()];
                        entry.results = vec![cook.result.clone()];
                        entry.cooking_time = Some(cook.time);
                        entry.experience = Some(cook.experience);
                    }
                    _ => {
                        entry.rule = station
                            .as_ref()
                            .map(crate::stations::ParsedStationRecipe::rule)
                    }
                }
                if parsed.is_some()
                    || cooking.len() > cooked
                    || entry.rule.is_some()
                    || !parsed_by_game
                {
                    by_type.entry(entry.kind.clone()).or_default().push(entry);
                }
            }
            if let Some(recipe) = &parsed {
                let (ingredients, result) = match recipe {
                    Recipe::Shaped { cells, result, .. } => (
                        cells.iter().flatten().collect::<Vec<_>>(),
                        result.item.as_deref(),
                    ),
                    Recipe::Shapeless {
                        ingredients,
                        result,
                    } => (ingredients.iter().collect(), result.item.as_deref()),
                    Recipe::Special(special) => (
                        special.ingredients(),
                        special.result().and_then(|result| result.item.as_deref()),
                    ),
                    Recipe::Mod(_) => (Vec::new(), None),
                };
                warn_unknown_recipe_items(name, ingredients, result, items);
            }
            if let Some(cook) = cooking.get(cooked) {
                warn_unknown_recipe_items(
                    name,
                    std::iter::once(&cook.ingredient),
                    Some(cook.result.item.as_ref()),
                    items,
                );
            }
            if let Some(station) = station.as_ref() {
                let (ingredients, result) = match station {
                    crate::stations::ParsedStationRecipe::Smithing(
                        crate::stations::Smithing::Transform {
                            template,
                            base,
                            addition,
                            result,
                            ..
                        },
                    ) => (
                        [template.as_ref(), Some(base), addition.as_ref()]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>(),
                        result.item.as_deref(),
                    ),
                    crate::stations::ParsedStationRecipe::Smithing(
                        crate::stations::Smithing::Trim {
                            template,
                            base,
                            addition,
                            ..
                        },
                    ) => (vec![template, base, addition], None),
                    crate::stations::ParsedStationRecipe::Stonecutting(recipe) => {
                        (vec![&recipe.input], Some(recipe.result.item.as_ref()))
                    }
                    crate::stations::ParsedStationRecipe::Brewing {
                        input,
                        reagent,
                        result,
                    } => (
                        vec![&input.ingredient, &reagent.ingredient],
                        Some(result.item.as_ref()),
                    ),
                };
                warn_unknown_recipe_items(name, ingredients, result, items);
            }
            if let Some(recipe) = parsed {
                crafting.push((name.clone(), recipe));
            }
        }
        if !errors.is_empty() {
            return Err(errors.join("\n").into());
        }
        let curses = crate::items::load_tags(root, "enchantment", overlay)?
            .remove("minecraft:curse")
            .unwrap_or_default();
        Ok(Self {
            mod_read_only,
            mod_crafting: !mod_api::__private::parts_installation::crafting_recipe_kinds()
                .is_empty(),
            crafting: crafting.into(),
            cooking: cooking.into(),
            by_type: by_type
                .into_iter()
                .map(|(kind, files)| (kind, files.into()))
                .collect(),
            meta,
            items: items.items.clone(),
            dye_items: dye_mix::build_dye_items(items),
            prototypes: items.component_defaults.clone(),
            curses,
            cook_index: Default::default(),
            property_additions: sources.property_additions.clone(),
        })
    }
    /// Match a `size`x`size` grid (row-major) against the crafting recipes.
    pub fn craft(
        &self,
        context: &LoopContext,
        grid: &[Option<ItemStack>],
        size: usize,
    ) -> Option<ItemStack> {
        self.find(context, grid, size).map(|(_, result)| result)
    }
    /// `craft` with the matched recipe's id (the file name without namespace).
    pub fn find(
        &self,
        context: &LoopContext,
        grid: &[Option<ItemStack>],
        size: usize,
    ) -> Option<(&str, ItemStack)> {
        self.find_with(context, grid, size, &|_| None)
    }
    /// `RecipeManager.getRecipeFor(CRAFTING, ...)` with a lookup for the scale
    /// of a filled map (map extending reads the map's saved data).
    pub fn find_with(
        &self,
        context: &LoopContext,
        grid: &[Option<ItemStack>],
        size: usize,
        map_scale: &dyn Fn(i32) -> Option<u8>,
    ) -> Option<(&str, ItemStack)> {
        self.find_for(context, Crafter::NOBODY, grid, size, map_scale)
    }
    /// `find_with` for a grid `crafter` crafts in: a mod choosing among the matches
    /// (`crafting_recipe_choice`) is told who it is.
    pub fn find_for(
        &self,
        context: &LoopContext,
        crafter: Crafter,
        grid: &[Option<ItemStack>],
        size: usize,
        map_scale: &dyn Fn(i32) -> Option<u8>,
    ) -> Option<(&str, ItemStack)> {
        self.find_with_dimensions(context, crafter, grid, size, size, size, map_scale)
    }
    /// `Recipe.matches` then `assemble` for one recipe: None when it does
    /// not match, Some(None) when it matches with nothing to make.
    fn assemble_if_matches(
        ctx: &Context,
        input: &Input,
        stacks: &[&ItemStack],
        recipe: &Recipe,
    ) -> Option<Option<ItemStack>> {
        match recipe {
            Recipe::Mod(_) => None,
            Recipe::Special(special) => special
                .matches(ctx, input, stacks)
                .then(|| special.assemble(ctx, input, stacks)),
            Recipe::Shaped {
                width,
                height,
                cells,
                result,
            } => {
                if *width != input.width
                    || *height != input.height
                    || cells.iter().flatten().count() != input.count()
                {
                    return None;
                }
                let matches = |mirror: bool| {
                    (0..*height).all(|y| {
                        (0..*width).all(|x| {
                            let rx = if mirror { width - 1 - x } else { x };
                            match (&cells[y * width + rx], input.get(x, y)) {
                                (None, None) => true,
                                (Some(i), Some(s)) => i.test_in(ctx.context, s),
                                _ => false,
                            }
                        })
                    })
                };
                (matches(false) || matches(true)).then(|| Some(result.create()))
            }
            Recipe::Shapeless {
                ingredients,
                result,
            } => matches_all(ctx.context, ingredients, stacks).then(|| Some(result.create())),
        }
    }
    /// `recipe.matches(craftSlots.asCraftInput())` for one recipe by id
    /// (`minecraft:name`).
    pub fn recipe_matches(
        &self,
        context: &LoopContext,
        id: &str,
        grid: &[Option<ItemStack>],
        size: usize,
    ) -> bool {
        let name = id.trim_start_matches("minecraft:");
        let Some(recipe) = self.crafting.exact(name) else {
            return false;
        };
        if let Recipe::Mod(recipe) = recipe {
            return recipe.assemble(context, grid, size).is_some();
        }
        let Some(input) = Input::of(grid, size) else {
            return false;
        };
        let stacks = InputStacks::from_input(&input);
        let ctx = Context {
            recipes: self,
            context,
            map_scale: &|_| None,
        };
        Self::assemble_if_matches(&ctx, &input, stacks.as_slice(), recipe).is_some()
    }
    /// `Recipe.placementInfo` of a crafting or cooking recipe by id; None for
    /// an unknown id, an empty placement when it is impossible to place.
    pub fn placement(&self, id: &str) -> Option<Placement> {
        let name = id.trim_start_matches("minecraft:");
        if let Some(c) = self.cooking.exact(name) {
            return Some(Placement::of(vec![Some(c.ingredient.clone())], None));
        }
        let recipe = self.crafting.exact(name)?;
        Some(match recipe {
            Recipe::Shaped {
                width,
                height,
                cells,
                ..
            } => Placement::of(cells.clone(), Some((*width, *height))),
            Recipe::Shapeless { ingredients, .. } => {
                Placement::of(ingredients.iter().cloned().map(Some).collect(), None)
            }
            Recipe::Special(Special::Transmute {
                input,
                material,
                max,
                ..
            }) => {
                let mut list = vec![Some(input.clone())];
                list.extend(std::iter::repeat_n(Some(material.clone()), *max));
                Placement::of(list, None)
            }
            Recipe::Special(Special::Dye { target, dye, .. }) => {
                Placement::of(vec![Some(target.clone()), Some(dye.clone())], None)
            }
            Recipe::Special(Special::Imbue {
                source, material, ..
            }) => Placement::of(
                (0..9)
                    .map(|i| Some(if i == 4 { source } else { material }.clone()))
                    .collect(),
                None,
            ),
            // CustomRecipe.placementInfo: NOT_PLACEABLE.
            Recipe::Special(_) | Recipe::Mod(_) => Placement::default(),
        })
    }
    /// The `experience` of the cooking recipe with this file name, and 0 for one this data
    /// pack does not have (a save from another pack can name it).
    /// `id` with or without the `minecraft:` namespace (a furnace keeps the full id).
    pub fn cooking_experience(&self, id: &str) -> f32 {
        self.cooking_recipe(id).map_or(0.0, |c| c.experience)
    }
    /// The cooking recipe with this file name, when this data pack has it
    /// (`RecipeAccess.byKey`). `id` with or without the `minecraft:` namespace.
    pub fn cooking_recipe(&self, id: &str) -> Option<&Cooking> {
        let id = id.strip_prefix("minecraft:").unwrap_or(id);
        self.cooking.exact(id)
    }
    /// The mod-created sets of this load, with fully qualified keys.
    pub fn custom_property_sets(&self) -> impl Iterator<Item = (&str, &HashSet<String>)> {
        self.property_additions.custom()
    }
    /// What mods added to the property set `key` (`furnace_input`).
    pub fn property_set(&self, key: &str) -> Option<&HashSet<String>> {
        self.property_additions.get(key)
    }
    /// Whether a furnace of recipe type `kind` (`minecraft:smelting`) takes
    /// `input` (`RecipePropertySet.test`): a recipe of that type names it, or
    /// a mod added it to the kind's input set.
    pub fn cooking_accepts(&self, context: &LoopContext, kind: &str, input: &ItemStack) -> bool {
        self.cook_placeable(context, kind, input).is_some()
            || crate::lan::recipes::PROPERTY_SETS
                .iter()
                .any(|(set, recipe_type, _)| {
                    *recipe_type == kind && self.property_additions.adds(set, &input.item)
                })
    }
}

/// Resolves the remainder from the stack at the moment it is consumed.
pub trait CraftingRemainder {
    /// What remains after one item of this current stack is consumed.
    fn crafting_remainder(&self, stack: &ItemStack) -> Option<ItemStack>;
}
impl CraftingRemainder for crate::items::Items {
    fn crafting_remainder(&self, stack: &ItemStack) -> Option<ItemStack> {
        self.get(&stack.item)?
            .crafting_remainder
            .as_deref()
            .map(|id| ItemStack::new(id, 1))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    fn serialized<'a>(
        recipes: &'a super::Recipes,
        serializer: &str,
    ) -> Vec<&'a super::RecipeSnapshot> {
        recipes
            .by_type
            .values()
            .flat_map(|entries| entries.iter())
            .filter(|recipe| recipe.json["type"] == serializer)
            .collect()
    }

    fn lc() -> &'static LoopContext {
        crate::test_resources::server_loop_context()
    }
    use super::*;
    use crate::banner::BannerLayer;
    use std::fs;

    pub(crate) fn registry(names: &[&str]) -> Items {
        let mut items = Items::empty();
        items.items = Arc::new(
            names
                .iter()
                .map(|name| {
                    let id: Arc<str> = qualified(name).into();
                    (
                        id.clone(),
                        crate::items::ItemInfo {
                            id,
                            max_stack: 64,
                            ..Default::default()
                        },
                    )
                })
                .collect(),
        );
        items
    }

    /// A recipe type without a namespace, or with an empty one, is vanilla's, as
    /// `Identifier.parse` reads it: `crafting_shapeless` and `:crafting_shapeless` are
    /// `minecraft:crafting_shapeless`.
    #[test]
    fn a_recipe_type_without_a_namespace_is_vanillas() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("data/minecraft/recipe");
        fs::create_dir_all(&folder).unwrap();
        let recipe = |kind: &str| {
            format!(
                r#"{{"type":"{kind}","ingredients":["minecraft:stone"],"result":{{"id":"minecraft:stick","count":3}}}}"#
            )
        };
        fs::write(folder.join("bare.json"), recipe("crafting_shapeless")).unwrap();
        fs::write(folder.join("empty.json"), recipe(":crafting_shapeless")).unwrap();
        let items = registry(&["stone", "stick"]);
        let load = crate::test_resources::server_load();
        let recipes = Recipes::load(root.path(), &items, &PackOverlay::NONE, &load).unwrap();
        assert_eq!(recipes.crafting.len(), 2);
        let ids: Vec<&str> = recipes.by_type["minecraft:crafting"]
            .iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(ids, ["minecraft:bare", "minecraft:empty"]);
    }

    #[test]
    fn recipes_naming_unknown_items_fail_the_load_together() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("data/minecraft/recipe");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("unknown_ingredient.json"),
            r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:unknown_item"],"result":{"id":"minecraft:stick"}}"#,
        )
        .unwrap();
        fs::write(
            folder.join("unknown_result.json"),
            r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:stick"],"result":{"id":"minecraft:unknown_result"}}"#,
        )
        .unwrap();
        fs::write(
            folder.join("known.json"),
            r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:stick"],"result":{"id":"minecraft:stick"}}"#,
        )
        .unwrap();
        let mut items = Items::for_tests(Default::default());
        let mut table = HashMap::new();
        table.insert(
            Arc::from("minecraft:stick"),
            crate::items::ItemInfo {
                id: Arc::from("minecraft:stick"),
                ..Default::default()
            },
        );
        items.items = Arc::new(table);

        let error = Recipes::load(
            root.path(),
            &items,
            &PackOverlay::NONE,
            &crate::test_resources::server_load(),
        )
        .err()
        .unwrap()
        .to_string();

        assert!(
            error.lines().any(|line| line.contains("unknown_ingredient")
                && line.contains("minecraft:unknown_item")
                && !line.contains("minecraft:stick")),
            "{error}"
        );
        assert!(
            error.lines().any(|line| line.contains("unknown_result")
                && line.contains("minecraft:unknown_result")
                && !line.contains("minecraft:stick")),
            "{error}"
        );
    }

    #[test]
    fn an_ordinary_datapack_rejects_legacy_ingredient_objects() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("data/minecraft/recipe");
        fs::create_dir_all(&folder).unwrap();
        for (name, ingredient) in [
            ("item", r#"{"item":"minecraft:stone"}"#),
            ("tag", r#"{"tag":"minecraft:planks"}"#),
        ] {
            fs::write(
                folder.join(format!("{name}.json")),
                format!(
                    r#"{{"type":"minecraft:crafting_shapeless","ingredients":[{ingredient}],"result":{{"id":"minecraft:stick"}}}}"#
                ),
            )
            .unwrap();
        }

        let items = registry(&["stone", "stick"]);
        let error = Recipes::load(
            root.path(),
            &items,
            &PackOverlay::NONE,
            &crate::test_resources::server_load(),
        )
        .err()
        .unwrap()
        .to_string();
        for file in ["item.json", "tag.json"] {
            assert!(
                error
                    .lines()
                    .any(|line| line.contains(file) && line.contains("invalid ingredient object")),
                "{error}"
            );
        }
    }

    /// ItemStackTemplate.apply applies the result patch after the input patch.
    #[test]
    fn transmute_result_patch_preserves_inheritance_and_explicit_removals() {
        let input_tag = json_tag(&serde_json::json!({
            "minecraft:damage": 5, "minecraft:lore": ["Old"]
        }));
        let (damage, extra) = crate::item_data::decode_components(Some(&input_tag));
        let input = ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: "minecraft:wooden_sword".into(),
            count: 1,
            damage,
            extra,
        };
        for (components, expected_damage, removed) in [
            (
                serde_json::json!({"minecraft:custom_name": "Kept"}),
                5,
                false,
            ),
            (
                serde_json::json!({"minecraft:custom_name": "Up", "!minecraft:damage": {}}),
                0,
                true,
            ),
            (
                serde_json::json!({"minecraft:custom_name": "Zero", "minecraft:damage": 0}),
                0,
                false,
            ),
        ] {
            let template = Template::parse(&serde_json::json!({
                "id": "minecraft:stone_sword", "components": components
            }))
            .unwrap();
            let output = template.over(&input, 0);
            assert_eq!(output.item.as_ref(), "minecraft:stone_sword");
            assert_eq!(output.damage, expected_damage);
            let encoded = crate::item_data::encode_components(&output).unwrap();
            assert_eq!(
                encoded.get("minecraft:lore"),
                input_tag.get("minecraft:lore")
            );
            assert_eq!(
                encoded.get("minecraft:custom_name"),
                Some(&json_tag(&components["minecraft:custom_name"]))
            );
            assert_eq!(encoded.get("!minecraft:damage").is_some(), removed);
            // A result patch setting zero must survive until the output's prototype is
            // known: that prototype may itself start damaged after native registration.
            assert_eq!(
                encoded.get("minecraft:damage"),
                (!removed).then_some(&Tag::Int(expected_damage as i32))
            );
        }
        let mut map = input.clone();
        map.data_mut().map_post_processing = Some(1);
        let template = Template::parse(&serde_json::json!({"id": "minecraft:filled_map"})).unwrap();
        let output = template.over(&map, 0);
        assert_eq!(output.data().unwrap().map_post_processing, Some(1));
        assert!(
            crate::item_data::encode_components(&output)
                .unwrap()
                .get("minecraft:map_post_processing")
                .is_none()
        );
    }

    #[test]
    fn result_count_is_bounded_like_vanilla() {
        let parse = |s: &str| Template::parse(&serde_json::from_str(s).unwrap());
        assert_eq!(parse(r#"{"id":"minecraft:stone"}"#).unwrap().count, 1);
        let top = parse(r#"{"id":"minecraft:stone","count":99}"#);
        assert_eq!(top.unwrap().count, 99);
        for bad in [
            "0",
            "100",
            "2147483648",
            "4294967295",
            "4294967296",
            "-1",
            "1.5",
            "\"2\"",
        ] {
            let json = format!(r#"{{"id":"minecraft:stone","count":{bad}}}"#);
            assert!(parse(&json).is_none(), "count {bad} must be rejected");
        }
    }

    /// A mod's recipe whose ingredient is one of NeoForge's standard shapes
    /// loads and carries the resolved items, where the plain string parser
    /// used to drop the file whole.
    #[test]
    fn a_neoforge_ingredient_recipe_loads() {
        let root =
            std::env::temp_dir().join(format!("horizon-neo-ingredient-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
        fs::create_dir_all(root.join("data/mymod/recipe")).unwrap();
        fs::write(
            root.join(horizon_items::content_namespaces::MARKER),
            br#"["mymod"]"#,
        )
        .unwrap();
        let recipe = r##"{
            "type": "minecraft:crafting_shapeless",
            "ingredients": [
                {"neoforge:ingredient_type": "neoforge:compound",
                 "children": ["minecraft:oak_planks", "minecraft:birch_planks"]},
                {"type": "neoforge:difference",
                 "base": ["minecraft:oak_planks", "minecraft:birch_planks"],
                 "subtracted": "minecraft:birch_planks"}
            ],
            "result": {"id": "minecraft:stick", "count": 4}
        }"##;
        fs::write(root.join("data/mymod/recipe/treated.json"), recipe).unwrap();
        let items = registry(&["oak_planks", "birch_planks", "stick"]);
        let recipes = Recipes::load(
            &root,
            &items,
            &PackOverlay::NONE,
            &crate::test_resources::server_load(),
        )
        .unwrap();
        assert_eq!(recipes.crafting.len(), 1);
        assert_eq!(recipes.crafting[0].0, "mymod:treated");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn repeated_tag_cells_keep_their_loads_members_and_order() {
        let load = |members: &[&str]| {
            let mut items = Items::for_tests(HashMap::new());
            items.set_tags(
                crate::items::TagRegistry::Item,
                HashMap::from([(
                    "test:wood".into(),
                    members.iter().map(|s| s.to_string()).collect(),
                )]),
            );
            let shaped = serde_json::json!({
                "type": "minecraft:crafting_shaped", "pattern": ["AA"],
                "key": {"A": "#test:wood"}, "result": {"id": "minecraft:stick"}
            });
            Recipes::from_sources(
                &std::env::temp_dir(),
                &items,
                &PackOverlay::NONE,
                vec![("test:sticks".into(), shaped)],
                &crate::test_resources::server_load(),
            )
            .unwrap()
        };
        let old = load(&["test:oak", "test:birch"]);
        let new = load(&["test:pine"]);
        let oak = ItemStack::new("test:oak", 1);
        for (recipes, expected, accepts) in [
            (&old, &["test:oak", "test:birch"][..], true),
            (&new, &["test:pine"][..], false),
        ] {
            let listed = serialized(recipes, "minecraft:crafting_shaped");
            let cells = &listed[0].ingredients;
            assert_eq!(cells.len(), 2);
            for cell in cells {
                assert_eq!(cell.order, expected);
                assert_eq!(cell.test_in(lc(), &oak), accepts);
            }
        }
    }

    /// `recipes_of_type` lists what the game parsed, typed from that parse:
    /// a shaped recipe with an unreadable key is in force nowhere, so it is
    /// not listed, and the readable one carries its cells and result.
    #[test]
    fn recipes_of_type_lists_only_what_the_game_parsed() {
        let recipe = |s: &str| {
            let file = Arc::new(serde_json::from_str::<Value>(s).unwrap());
            (file.clone(), file)
        };
        let named = |name: &str, s: &str| {
            let (file, resolved) = recipe(s);
            ResolvedRecipe {
                name: format!("mymod:{name}"),
                file,
                resolved,
            }
        };
        let sources = ResolvedSources {
            recipes: vec![
                named(
                    "good",
                    r#"{"type":"minecraft:crafting_shaped","group":"g","pattern":["AA"," A"],
                        "key":{"A":"minecraft:stone"},"result":{"id":"minecraft:stick","count":2}}"#,
                ),
                named(
                    "bad",
                    r#"{"type":"minecraft:crafting_shaped","pattern":["AB"],
                        "key":{"A":"minecraft:stone","B":{"type":"mymod:nope"}},
                        "result":{"id":"minecraft:stick"}}"#,
                ),
            ],
            ..ResolvedSources::default()
        };
        let items = registry(&["stone", "stick"]);
        let recipes =
            Recipes::from_resolved(&std::env::temp_dir(), &items, &PackOverlay::NONE, &sources)
                .unwrap();
        let listed = &serialized(&recipes, "minecraft:crafting_shaped");
        assert_eq!(listed.len(), 1, "the dropped recipe is not listed");
        assert_eq!(listed[0].id, "mymod:good");
        assert_eq!(listed[0].group, "g");
        assert_eq!(listed[0].ingredients.len(), 3, "its three filled cells");
        assert_eq!(listed[0].results[0].item.as_ref(), "minecraft:stick");
        assert_eq!(listed[0].results[0].count, 2);
    }

    #[test]
    fn recipe_rule_views_share_station_and_crafting_parses() {
        mod_platform::testing::with_recipe_types(&["example:machine"], || {
            let named = |name: &str, json: &str| {
                let file = Arc::new(serde_json::from_str::<Value>(json).unwrap());
                ResolvedRecipe {
                    name: name.into(),
                    resolved: file.clone(),
                    file,
                }
            };
            let sources = ResolvedSources {
                recipes: vec![
                    named(
                        "cut",
                        r#"{"type":"minecraft:stonecutting","ingredient":"minecraft:stone","result":{"id":"minecraft:stick","count":2}}"#,
                    ),
                    named(
                        "smith",
                        r#"{"type":"minecraft:smithing_transform","template":"minecraft:stick","base":"minecraft:stone","addition":"minecraft:iron_ingot","result":{"id":"minecraft:diamond"}}"#,
                    ),
                    named(
                        "transmute",
                        r#"{"type":"minecraft:crafting_transmute","input":"minecraft:stone","material":"minecraft:stick","material_count":{"min":2,"max":4},"add_material_count_to_result":true,"result":{"id":"minecraft:diamond","count":2,"components":{"minecraft:damage":0,"!minecraft:custom_name":{}}}}"#,
                    ),
                    named(
                        "trim",
                        r#"{"type":"minecraft:smithing_trim","template":"minecraft:stick","base":"minecraft:stone","addition":"minecraft:iron_ingot","pattern":"minecraft:coast"}"#,
                    ),
                    named("custom", r#"{"type":"example:machine","value":42}"#),
                ],
                ..ResolvedSources::default()
            };
            let items = registry(&["stone", "stick", "iron_ingot", "diamond"]);
            let root = std::env::temp_dir();
            let recipes =
                Recipes::from_resolved(&root, &items, &PackOverlay::NONE, &sources).unwrap();
            let stations = crate::stations::StationRecipes::from_sources(&root, &items, &sources);
            let cuts = &recipes.by_type["minecraft:stonecutting"];
            assert_eq!(cuts.len(), 1);
            let Some(crate::crafting::RecipeRule::Stonecutting { input, result }) = &cuts[0].rule
            else {
                panic!("missing stonecutting rule")
            };
            assert_eq!(input.order, ["minecraft:stone"]);
            assert_eq!(result.count, 2);
            assert_eq!(stations.stonecutting[0].result, *result);
            let smith = &serialized(&recipes, "minecraft:smithing_transform")[0];
            let Some(crate::crafting::RecipeRule::SmithingTransform { base, result, .. }) =
                &smith.rule
            else {
                panic!("missing smithing rule")
            };
            assert_eq!(base.order, ["minecraft:stone"]);
            assert_eq!(result.item.as_deref(), Some("minecraft:diamond"));
            assert!(
                smith.results.is_empty(),
                "smithing output inherits components"
            );
            let transmute = &serialized(&recipes, "minecraft:crafting_transmute")[0];
            let Some(crate::crafting::RecipeRule::Transmute {
                min,
                max,
                add_count,
                result,
                ..
            }) = &transmute.rule
            else {
                panic!("missing transmute rule")
            };
            assert_eq!((*min, *max, *add_count), (2, 4, true));
            assert_eq!(result.item.as_deref(), Some("minecraft:diamond"));
            let patch = result
                .components
                .as_ref()
                .expect("component patch retained");
            assert!(patch.get("minecraft:damage").is_some());
            assert!(patch.get("!minecraft:custom_name").is_some());
            let trim = &serialized(&recipes, "minecraft:smithing_trim")[0];
            let Some(crate::crafting::RecipeRule::SmithingTrim {
                pattern, addition, ..
            }) = &trim.rule
            else {
                panic!("missing smithing trim rule")
            };
            assert!(
                matches!(pattern, crate::crafting::RecipeTrimPattern::Reference(id) if id == "minecraft:coast")
            );
            assert_eq!(addition.order, ["minecraft:iron_ingot"]);
            assert!(trim.results.is_empty());
            assert!(
                transmute.results.is_empty(),
                "grid-dependent output is not fixed"
            );
            let grid = [
                Some(ItemStack::new("minecraft:stone", 1)),
                Some(ItemStack::new("minecraft:stick", 1)),
                Some(ItemStack::new("minecraft:stick", 1)),
                None,
            ];
            let output = recipes.craft(lc(), &grid, 2).expect("transmute matches");
            assert_eq!(output.item.as_ref(), "minecraft:diamond");
            assert_eq!(output.count, 4);
            let custom = &recipes.by_type["example:machine"][0];
            assert!(custom.rule.is_none());
            assert_eq!(custom.json["value"], 42);
        });
    }

    /// A brewing recipe's snapshot carries its typed rule: the bottle and
    /// reagent potion ingredients and the fixed output stack.
    #[test]
    fn brewing_recipes_carry_a_typed_rule() {
        let file = Arc::new(
            serde_json::from_str::<Value>(
                r#"{"type":"minecraft:brewing",
                    "input":{"item":"minecraft:potion","potion_contents":{"potions":"minecraft:water"}},
                    "reagent":{"item":"minecraft:nether_wart"},
                    "output":{"id":"minecraft:potion","components":{"minecraft:potion_contents":{"potion":"minecraft:awkward"}}}}"#,
            )
            .unwrap(),
        );
        let sources = ResolvedSources {
            recipes: vec![ResolvedRecipe {
                name: "brewing/test".into(),
                resolved: file.clone(),
                file,
            }],
            ..ResolvedSources::default()
        };
        let items = registry(&["potion", "nether_wart"]);
        let recipes =
            Recipes::from_resolved(&std::env::temp_dir(), &items, &PackOverlay::NONE, &sources)
                .unwrap();
        let brews = &recipes.by_type["minecraft:brewing"];
        assert_eq!(brews.len(), 1);
        let Some(crate::crafting::RecipeRule::Brewing {
            input,
            reagent,
            result,
        }) = &brews[0].rule
        else {
            panic!("missing brewing rule");
        };
        assert_eq!(input.ingredient.order, ["minecraft:potion"]);
        assert_eq!(
            input.potions.as_deref(),
            Some(&["minecraft:water".to_owned()][..])
        );
        assert_eq!(reagent.ingredient.order, ["minecraft:nether_wart"]);
        assert_eq!(reagent.potions, None);
        assert_eq!(result.item.as_ref(), "minecraft:potion");
        assert_eq!(result.potion(), Some("minecraft:awkward"));
    }

    #[test]
    fn recipe_template_patch_survives_special_and_smithing_parse() {
        let items = registry(&["diamond", "white_banner", "shield", "stone"]);
        let template = r#"{"id":"minecraft:diamond","count":2,"components":{"minecraft:custom_data":{"rule":1}}}"#;
        let named = |name: &str, json: String| {
            let file = Arc::new(serde_json::from_str::<Value>(&json).unwrap());
            ResolvedRecipe {
                name: name.into(),
                resolved: file.clone(),
                file,
            }
        };
        let sources = ResolvedSources {
            recipes: vec![
                named(
                    "banner",
                    format!(
                        r#"{{"type":"minecraft:crafting_special_bannerduplicate","banner":"minecraft:white_banner","result":{template}}}"#
                    ),
                ),
                named(
                    "shield",
                    format!(
                        r#"{{"type":"minecraft:crafting_special_shielddecoration","banner":"minecraft:white_banner","target":"minecraft:shield","result":{template}}}"#
                    ),
                ),
                named(
                    "smith",
                    format!(
                        r#"{{"type":"minecraft:smithing_transform","base":"minecraft:stone","result":{template}}}"#
                    ),
                ),
            ],
            ..ResolvedSources::default()
        };
        let recipes =
            Recipes::from_resolved(&std::env::temp_dir(), &items, &PackOverlay::NONE, &sources)
                .unwrap();
        for kind in [
            "minecraft:crafting_special_bannerduplicate",
            "minecraft:crafting_special_shielddecoration",
            "minecraft:smithing_transform",
        ] {
            let result = match serialized(&recipes, kind)[0].rule.as_ref().unwrap() {
                crate::crafting::RecipeRule::BannerDuplicate { result, .. }
                | crate::crafting::RecipeRule::ShieldDecoration { result, .. }
                | crate::crafting::RecipeRule::SmithingTransform { result, .. } => result,
                _ => panic!("wrong rule"),
            };
            assert_eq!(result.item.as_deref(), Some("minecraft:diamond"));
            assert_eq!(result.count, 2);
            assert_eq!(
                result
                    .components
                    .as_ref()
                    .unwrap()
                    .get("minecraft:custom_data")
                    .unwrap()
                    .get("rule"),
                Some(&Tag::Byte(1))
            );
        }
    }

    #[test]
    fn all_special_rule_variants_project_from_loaded_recipes() {
        let cases = [
            (
                "crafting_special_bannerduplicate",
                r#"{"banner":"test:banner","result":"test:banner"}"#,
            ),
            (
                "crafting_special_shielddecoration",
                r#"{"banner":"test:banner","target":"test:shield","result":"test:shield"}"#,
            ),
            (
                "crafting_dye",
                r#"{"target":"test:target","dye":"test:dye","result":"test:result"}"#,
            ),
            (
                "crafting_imbue",
                r#"{"source":"test:source","material":"test:material","result":"test:result"}"#,
            ),
            (
                "crafting_special_bookcloning",
                r#"{"source":"test:source","material":"test:material","allowed_generations":{"min":0,"max":2},"result":"test:result"}"#,
            ),
            (
                "crafting_special_firework_rocket",
                r#"{"shell":"test:shell","fuel":"test:fuel","star":"test:star","result":"test:result"}"#,
            ),
            (
                "crafting_special_firework_star",
                r#"{"dye":"test:dye","fuel":"test:fuel","trail":"test:trail","twinkle":"test:twinkle","shapes":{"star":"test:shape"},"result":"test:result"}"#,
            ),
            (
                "crafting_special_firework_star_fade",
                r#"{"dye":"test:dye","target":"test:target","result":"test:result"}"#,
            ),
            (
                "crafting_special_mapextending",
                r#"{"map":"test:map","material":"test:material","result":"test:result"}"#,
            ),
            (
                "crafting_decorated_pot",
                r#"{"back":"test:back","left":"test:left","right":"test:right","front":"test:front","result":"test:result"}"#,
            ),
            ("crafting_special_repairitem", "{}"),
        ];
        let sources = ResolvedSources {
            recipes: cases
                .iter()
                .map(|(kind, json)| {
                    let mut v: Value = serde_json::from_str(json).unwrap();
                    v["type"] = format!("minecraft:{kind}").into();
                    let file = Arc::new(v);
                    ResolvedRecipe {
                        name: format!("test:{kind}"),
                        resolved: file.clone(),
                        file,
                    }
                })
                .collect(),
            ..ResolvedSources::default()
        };
        let items = registry(&[
            "test:banner",
            "test:shield",
            "test:target",
            "test:dye",
            "test:result",
            "test:source",
            "test:material",
            "test:shell",
            "test:fuel",
            "test:star",
            "test:trail",
            "test:twinkle",
            "test:shape",
            "test:map",
            "test:back",
            "test:left",
            "test:right",
            "test:front",
        ]);
        let recipes =
            Recipes::from_resolved(&std::env::temp_dir(), &items, &PackOverlay::NONE, &sources)
                .unwrap();
        for (kind, _) in cases {
            let entries = serialized(&recipes, &format!("minecraft:{kind}"));
            assert_eq!(entries.len(), 1, "{kind}");
            let rule = entries[0].rule.as_ref().expect(kind);
            use crate::crafting::RecipeRule as R;
            assert!(
                matches!(
                    (kind, rule),
                    (
                        "crafting_special_bannerduplicate",
                        R::BannerDuplicate { .. }
                    ) | (
                        "crafting_special_shielddecoration",
                        R::ShieldDecoration { .. }
                    ) | ("crafting_dye", R::Dye { .. })
                        | ("crafting_imbue", R::Imbue { .. })
                        | ("crafting_special_bookcloning", R::BookCloning { .. })
                        | ("crafting_special_firework_rocket", R::FireworkRocket { .. })
                        | ("crafting_special_firework_star", R::FireworkStar { .. })
                        | (
                            "crafting_special_firework_star_fade",
                            R::FireworkStarFade { .. }
                        )
                        | ("crafting_special_mapextending", R::MapExtending { .. })
                        | ("crafting_decorated_pot", R::DecoratedPot { .. })
                        | ("crafting_special_repairitem", R::RepairItem)
                ),
                "{kind}: {rule:?}"
            );
            assert!(entries[0].results.is_empty(), "{kind} is dynamic");
        }
    }

    /// NeoForge's standard ingredient shapes resolve to their flat item
    /// lists; a kind the loader doesn't know still fails the file.
    #[test]
    fn an_unclaimed_ingredient_kind_fails_and_dedup_keeps_order() {
        let items = Items::for_tests(HashMap::new());
        let json = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        assert!(
            Ingredient::parse(&json(r#"{"type":"mymod:aspect","aspect":"fire"}"#), &items)
                .is_none()
        );
        assert!(Ingredient::parse(&json(r#"{"type":"minecraft:future_shape"}"#), &items).is_none());
        assert!(Ingredient::parse(&json(r#"{"type":"aspect"}"#), &items).is_none());
        let mut list = vec!["b".to_string(), "a".to_string(), "b".to_string()];
        mod_api::__private::dedup_keep_order(&mut list);
        assert_eq!(list, vec!["b".to_string(), "a".to_string()]);
    }

    /// NeoForge's shapes keep their children, and matching a concrete
    /// stack asks each child its own way — any for compound, all for
    /// intersection, base-but-not-subtracted for difference. A mod's own
    /// kind among the children answers through its hook the same way
    /// (proven on a staged build).
    #[test]
    fn nested_shapes_test_each_child_their_own_way() {
        let items = Items::for_tests(HashMap::new());
        let parse = |s: &str| {
            Ingredient::parse(&serde_json::from_str::<Value>(s).unwrap(), &items).unwrap()
        };
        let stack = |n: &str| ItemStack::new(n, 1);
        let compound = parse(
            r#"{"type":"neoforge:compound","children":["minecraft:oak_planks","minecraft:birch_planks"]}"#,
        );
        assert!(compound.children.is_some(), "the children stay with it");
        assert!(compound.test_in(lc(), &stack("minecraft:oak_planks")));
        assert!(compound.test_in(lc(), &stack("minecraft:birch_planks")));
        assert!(!compound.test_in(lc(), &stack("minecraft:stone")));
        let inter = parse(
            r#"{"type":"neoforge:intersection","ingredients":["minecraft:oak_planks",["minecraft:oak_planks","minecraft:birch_planks"]]}"#,
        );
        assert!(inter.test_in(lc(), &stack("minecraft:oak_planks")));
        assert!(!inter.test_in(lc(), &stack("minecraft:birch_planks")));
        let diff = parse(
            r#"{"type":"neoforge:difference","base":["minecraft:oak_planks","minecraft:birch_planks"],"subtracted":"minecraft:birch_planks"}"#,
        );
        assert!(diff.test_in(lc(), &stack("minecraft:oak_planks")));
        assert!(!diff.test_in(lc(), &stack("minecraft:birch_planks")));
    }

    #[test]
    fn neoforge_ingredient_shapes_parse() {
        let mut tags = HashMap::new();
        tags.insert(
            "minecraft:planks".to_owned(),
            ["minecraft:oak_planks", "minecraft:birch_planks"]
                .iter()
                .map(|s| s.to_string())
                .collect::<HashSet<_>>(),
        );
        let items = Items::for_tests(tags);
        let json = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        // Compound (`CompoundIngredient`): any child matching is enough —
        // the union of their items, a tag beside an item gives both.
        let union = Ingredient::parse(
            &json(r##"{"neoforge:ingredient_type":"neoforge:compound","children":["#minecraft:planks","minecraft:stone"]}"##),
            &items)
        .unwrap();
        // The tag's items come from a HashSet: their order is not fixed.
        let mut all = union.order.clone();
        all.sort();
        assert_eq!(
            all,
            [
                "minecraft:birch_planks",
                "minecraft:oak_planks",
                "minecraft:stone"
            ]
        );
        // Intersection: every child must match — only the items all name.
        let both = Ingredient::parse(
            &json(r##"{"type":"neoforge:intersection","children":["#minecraft:planks","minecraft:oak_planks"]}"##),
            &items)
        .unwrap();
        assert_eq!(both.order, ["minecraft:oak_planks"]);
        // Difference: the base without the subtracted.
        let no_oak = Ingredient::parse(
            &json(r##"{"type":"neoforge:difference","base":"#minecraft:planks","subtracted":"minecraft:oak_planks"}"##),
            &items)
        .unwrap();
        assert_eq!(no_oak.order, ["minecraft:birch_planks"]);
        // An empty intersection and an unknown kind fail the file, as today.
        let empty = Ingredient::parse(
            &json(
                r#"{"type":"neoforge:intersection","children":["minecraft:oak_planks","minecraft:birch_planks"]}"#,
            ),
            &items,
        );
        assert!(empty.is_none());
        let unknown =
            Ingredient::parse(&json(r#"{"type":"mymod:aspect","aspect":"fire"}"#), &items);
        assert!(unknown.is_none());
    }

    fn ingredient(items: &[&str]) -> Ingredient {
        Ingredient::of(items.iter().map(|s| (*s).to_owned()).collect())
    }
    fn patterned(item: &str) -> ItemStack {
        let mut s = ItemStack::new(item, 1);
        s.data_mut().banner_patterns = vec![BannerLayer::new("minecraft:cross", "red")];
        s
    }
    /// About vanilla's count of cooking recipes: four kinds, ingredients of
    /// one to twelve items, overlapping (several recipes take some items).
    fn cooking_book() -> Recipes {
        let kinds = ["smelting", "blasting", "smoking", "campfire_cooking"];
        let cooking = (0..320usize)
            .map(|i| Cooking {
                id: format!("r{i}"),
                category: "misc".into(),
                group: String::new(),
                kind: kinds[i % 4].into(),
                ingredient: Ingredient::of(
                    (0..1 + i % 12)
                        .map(|k| format!("minecraft:item_{}", (i * 7 + k * 13) % 400))
                        .collect(),
                ),
                result: ItemStack::new("minecraft:stone", 1),
                experience: 0.1,
                time: 200,
            })
            .collect::<Vec<_>>();
        Recipes {
            mod_read_only: Vec::new(),
            mod_crafting: false,
            crafting: Vec::new().into(),
            cooking: cooking.into(),
            by_type: HashMap::new(),
            meta: HashMap::new(),
            items: Default::default(),
            dye_items: Default::default(),
            prototypes: Default::default(),
            curses: HashSet::new(),
            cook_index: Default::default(),
            property_additions: PropertyAdditions::default(),
        }
    }
    #[test]
    fn recipe_ids_keep_the_first_matching_spelling_after_edits() {
        let mut recipes = Recipes::empty();
        for (id, count) in [
            ("mod:other", 1),
            ("oak", 2),
            ("minecraft:oak", 3),
            ("oak", 4),
        ] {
            recipes.crafting.push((
                id.into(),
                Recipe::Shapeless {
                    ingredients: vec![ingredient(&["minecraft:oak_log"])],
                    result: Template::parse(
                        &serde_json::json!({"id":"minecraft:stick","count":count}),
                    )
                    .unwrap(),
                },
            ));
        }
        let grid = [Some(ItemStack::new("minecraft:oak_log", 1))];
        let check = |recipes: &Recipes| {
            for id in [
                "mod:other",
                "oak",
                "minecraft:oak",
                "minecraft:minecraft:oak",
                "missing",
            ] {
                let bare = id.strip_prefix("minecraft:").unwrap_or(id);
                let first = recipes.crafting.iter().find(|(n, _)| n == id || n == bare);
                assert_eq!(
                    recipes.recipe(id).map(std::ptr::from_ref),
                    first.map(|(_, r)| std::ptr::from_ref(r)),
                    "{id}"
                );
                let (name, stack) = recipes
                    .find_hinted(lc(), Crafter::NOBODY, &grid, 1, Some(id), &|_| None)
                    .unwrap();
                let (expected, recipe) = first.unwrap_or(&recipes.crafting[0]);
                let Recipe::Shapeless { result, .. } = recipe else {
                    unreachable!()
                };
                assert_eq!(
                    (name, stack.count),
                    (expected.as_str(), result.count),
                    "{id}"
                );
            }
        };
        check(&recipes);
        recipes.crafting.swap(1, 2);
        check(&recipes);
        recipes.crafting[2].0 = "mod:renamed".into();
        check(&recipes);
        assert!(recipes.recipe("mod:renamed").is_some());
        assert!(recipes.recipe_matches(lc(), "minecraft:minecraft:oak", &grid, 1));
    }

    #[test]
    fn cooking_ids_strip_one_prefix_but_placement_strips_all() {
        let mut recipes = cooking_book();
        recipes.cooking.truncate(3);
        for (recipe, id) in recipes
            .cooking
            .iter_mut()
            .zip(["oak", "minecraft:oak", "oak"])
        {
            recipe.id = id.into();
        }
        for id in ["oak", "minecraft:oak", "minecraft:minecraft:oak", "missing"] {
            let bare = id.strip_prefix("minecraft:").unwrap_or(id);
            let expected = recipes.cooking.iter().find(|c| c.id == bare);
            assert_eq!(
                recipes.cooking_recipe(id).map(|c| &c.ingredient.items),
                expected.map(|c| &c.ingredient.items),
                "{id}"
            );
        }
        let placement = recipes.placement("minecraft:minecraft:oak").unwrap();
        assert_eq!(
            placement.ingredients[0].items,
            recipes.cooking[0].ingredient.items
        );
    }

    #[test]
    fn only_types_outside_minecraft_are_custom() {
        let kind = |json: &str| {
            let v: Value = serde_json::from_str(json).unwrap();
            custom_type(&v).map(str::to_owned)
        };
        assert_eq!(
            kind(r#"{"type":"mymod:crusher"}"#).as_deref(),
            Some("mymod:crusher")
        );
        assert_eq!(kind(r#"{"type":"minecraft:smelting"}"#), None);
        assert_eq!(kind(r#"{"type":"minecraft:from_a_later_version"}"#), None);
        assert_eq!(kind(r#"{"type":"no_namespace"}"#), None);
        assert_eq!(kind(r#"{"type":7}"#), None);
        assert_eq!(kind("{}"), None);
    }
    /// Recipes of every type land in `by_type`, in file order, with the id the
    /// file has; a data pack overrides by id and adds more; a recipe of a mod's
    /// own type is kept as its file says and isn't crafted.
    #[test]
    fn custom_recipes_load_by_type_with_pack_override() {
        mod_platform::testing::with_recipe_types(
            &["mymod:crusher", "mymod:mixer", "pack:press"],
            || {
                let root = std::env::temp_dir()
                    .join(format!("horizon-custom-recipes-{}", std::process::id()));
                let _ = fs::remove_dir_all(&root);
                fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
                fs::create_dir_all(root.join("data/mymod/recipe")).unwrap();
                fs::write(
                    root.join(horizon_items::content_namespaces::MARKER),
                    br#"["mymod"]"#,
                )
                .unwrap();
                let file = |kind: &str, tag: &str| {
                    format!(r#"{{"type":"{kind}","tag":"{tag}"}}"#).into_bytes()
                };
                fs::write(
                    root.join("data/mymod/recipe/a.json"),
                    file("mymod:crusher", "a"),
                )
                .unwrap();
                fs::write(
                    root.join("data/mymod/recipe/b.json"),
                    file("mymod:crusher", "b"),
                )
                .unwrap();
                fs::write(
                    root.join("data/mymod/recipe/c.json"),
                    file("mymod:mixer", "c"),
                )
                .unwrap();
                fs::create_dir_all(root.join("data/mymod/recipe/deep/er")).unwrap();
                fs::write(
                    root.join("data/mymod/recipe/deep/er/d.json"),
                    file("mymod:mixer", "d"),
                )
                .unwrap();
                fs::write(
                    root.join("data/minecraft/recipe/later.json"),
                    file("minecraft:from_a_later_version", "x"),
                )
                .unwrap();
                // A vanilla type needs ingredients the loader accepts to be a recipe at all.
                let cutting = |tag: &str| {
                    format!(
                r#"{{"type":"minecraft:stonecutting","tag":"{tag}","ingredient":"minecraft:stone","result":{{"id":"minecraft:stone_bricks"}}}}"#
            )
            .into_bytes()
                };
                fs::write(
                    root.join("data/minecraft/recipe/iron_ingot.json"),
                    cutting("vanilla-iron"),
                )
                .unwrap();
                let items = registry(&["stone", "stone_bricks"]);
                let error = Recipes::load(
                    &root,
                    &items,
                    &PackOverlay::NONE,
                    &crate::test_resources::server_load(),
                )
                .err()
                .unwrap()
                .to_string();
                assert!(
                    error.contains("later.json")
                        && error.contains("minecraft:from_a_later_version"),
                    "{error}"
                );
                fs::remove_file(root.join("data/minecraft/recipe/later.json")).unwrap();
                let recipes = Recipes::load(
                    &root,
                    &items,
                    &PackOverlay::NONE,
                    &crate::test_resources::server_load(),
                )
                .unwrap();
                let ids = |kind: &str| -> Vec<String> {
                    recipes.by_type[kind].iter().map(|r| r.id.clone()).collect()
                };
                assert_eq!(ids("mymod:crusher"), ["mymod:a", "mymod:b"]);
                assert_eq!(ids("mymod:mixer"), ["mymod:c", "mymod:deep/er/d"]);
                // A `minecraft` type 26.3 doesn't have is no recipe, as in `RecipeManager`.
                assert!(
                    !recipes
                        .by_type
                        .contains_key("minecraft:from_a_later_version")
                );
                // Vanilla's types answer through the same table (a type the game doesn't parse keeps its file;
                // one it parses and drops, `minecraft:smelting` with no result, is no recipe).
                assert_eq!(ids("minecraft:stonecutting"), ["minecraft:iron_ingot"]);
                // Not crafted, and no recipe-book meta of their own.
                assert!(recipes.crafting.is_empty() && recipes.cooking.is_empty());
                assert!(!recipes.meta.keys().any(|k| k.starts_with("mymod:")));
                // A pack replaces `mymod:b`, and adds `pack:d` and a `minecraft:p` of its own type.
                let packs = [
                    (
                        "recipe/mymod:b".to_owned(),
                        vec![file("mymod:crusher", "pack-b")],
                    ),
                    ("recipe/pack:d".to_owned(), vec![file("mymod:crusher", "d")]),
                    (
                        "recipe/minecraft:iron_ingot".to_owned(),
                        vec![cutting("pack-iron")],
                    ),
                    (
                        "recipe/minecraft:p".to_owned(),
                        vec![file("pack:press", "p")],
                    ),
                ];
                let recipes = Recipes::load(
                    &root,
                    &items,
                    &PackOverlay::new(&packs),
                    &crate::test_resources::server_load(),
                )
                .unwrap();
                let crusher = &recipes.by_type["mymod:crusher"];
                assert_eq!(
                    crusher.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
                    ["mymod:a", "mymod:b", "pack:d"]
                );
                assert_eq!(crusher[1].json["tag"], "pack-b");
                assert_eq!(recipes.by_type["pack:press"][0].id, "minecraft:p");
                assert_eq!(
                    recipes.by_type["minecraft:stonecutting"][0].json["tag"],
                    "pack-iron"
                );
                let _ = fs::remove_dir_all(&root);
            },
        );
    }
    #[test]
    fn a_recipe_result_needs_an_item_and_a_sane_count() {
        let result = |json: &str| recipe_result(&serde_json::from_str(json).unwrap());
        let stack = result(r#"{"id":"minecraft:iron_ingot","count":2}"#).unwrap();
        assert_eq!((&*stack.item, stack.count), ("minecraft:iron_ingot", 2));
        assert_eq!(result(r#"{"id":"minecraft:iron_ingot"}"#).unwrap().count, 1);
        assert!(result(r#"{"count":2}"#).is_none());
        assert!(result(r#"{"id":"minecraft:iron_ingot","count":0}"#).is_none());
    }
    #[test]
    fn a_recipe_result_can_be_a_bare_item_id() {
        // `ItemStackTemplate.CODEC` falls back to `Item.CODEC`: `"result": "mod:item"` is one item.
        let result = |json: &str| recipe_result(&serde_json::from_str(json).unwrap());
        let stack = result(r#""ruby:ruby""#).unwrap();
        assert_eq!((&*stack.item, stack.count), ("ruby:ruby", 1));
        // The `item` key of older versions is no `id`, and a number names no item.
        assert!(result(r#"{"item":"ruby:ruby"}"#).is_none());
        assert!(result("42").is_none());
    }
    #[test]
    fn a_shapeless_recipe_makes_the_item_its_bare_result_names() {
        let root = std::env::temp_dir().join(format!("horizon-bare-result-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
        fs::write(
            root.join("data/minecraft/recipe/bare.json"),
            br#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:flint"],"result":"minecraft:stick"}"#,
        )
        .unwrap();
        let items = registry(&["flint", "stick"]);
        let recipes = Recipes::load(
            &root,
            &items,
            &PackOverlay::NONE,
            &crate::test_resources::server_load(),
        )
        .unwrap();
        let grid = [Some(ItemStack::new("minecraft:flint", 1)), None, None, None];
        let (_, made) = recipes.find(lc(), &grid, 2).unwrap();
        assert_eq!((&*made.item, made.count), ("minecraft:stick", 1));
        let _ = fs::remove_dir_all(&root);
    }

    /// ResourceManagerRegistryLoadTask registers by resource-file Identifier,
    /// and RecipeMap keeps that order when taking the first matching recipe,
    /// for the crafting grid and the furnaces alike.
    #[test]
    fn recipe_selection_follows_resource_file_order() {
        let root =
            std::env::temp_dir().join(format!("horizon-recipe-order-{}", std::process::id()));
        fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
        let items = Items::for_tests(HashMap::new());
        let crafting = |item: &str| {
            serde_json::json!({
                "type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:flint"],
                "result": {"id": item}
            })
        };
        let smelting = |item: &str| {
            serde_json::json!({
                "type": "minecraft:smelting", "ingredient": "minecraft:flint",
                "result": {"id": item}
            })
        };
        let flint = ItemStack::new("minecraft:flint", 1);
        let cases = [
            (vec!["minecraft:z_pick", "parity:a_pick"], "parity:a_pick"),
            (
                vec!["a_priority:z_pick", "z_priority:a_pick"],
                "z_priority:a_pick",
            ),
            (
                vec!["z_priority:equal", "a_priority:equal"],
                "a_priority:equal",
            ),
            // File names include .json: '-' sorts before the parent's '.'.
            (
                vec!["parity:prefix", "parity:prefix-early"],
                "parity:prefix-early",
            ),
            (vec!["z_pick", "parity:a_pick"], "parity:a_pick"),
        ];
        let kinds: [(&str, &dyn Fn(&str) -> serde_json::Value); 2] =
            [("crafting", &crafting), ("smelting", &smelting)];
        for (ids, expected) in cases {
            for (kind, recipe) in kinds {
                for reverse in [false, true] {
                    let mut sources: Vec<_> = ids
                        .iter()
                        .map(|id| (id.to_string(), recipe("minecraft:stick")))
                        .collect();
                    if reverse {
                        sources.reverse();
                    }
                    let recipes = Recipes::from_sources(
                        &root,
                        &items,
                        &PackOverlay::NONE,
                        sources,
                        &crate::test_resources::server_load(),
                    )
                    .unwrap();
                    let (id, result) = match kind {
                        "crafting" => recipes.find(lc(), &[Some(flint.clone())], 1).unwrap(),
                        _ => {
                            let c = recipes.cook(lc(), "minecraft:smelting", &flint).unwrap();
                            (c.id.as_str(), c.result.clone())
                        }
                    };
                    assert_eq!(
                        id, expected,
                        "{kind}, input order: {ids:?}, reversed={reverse}"
                    );
                    assert_eq!(&*result.item, "minecraft:stick");
                }
            }
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// A recipe whose `neoforge:conditions` hold loads, one whose don't is
    /// silently absent, from the root's own files and a pack's alike.
    #[test]
    fn load_conditions_gate_recipes() {
        mod_platform::testing::with_recipe_types(&["mymod:crusher"], || {
            let root =
                std::env::temp_dir().join(format!("horizon-conditions-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
            fs::write(
                root.join(horizon_items::content_namespaces::MARKER),
                br#"["mymod"]"#,
            )
            .unwrap();
            fs::write(
                root.join(horizon_mod_package::enabled::MARKER),
                br#"{"mymod":"both"}"#,
            )
            .unwrap();
            let file = |conditions: &str, tag: &str| {
                format!(
                    r#"{{"type":"mymod:crusher","tag":"{tag}","neoforge:conditions":{conditions}}}"#
                )
                .into_bytes()
            };
            // `mymod` is in the root, `ic2` is not.
            fs::write(
                root.join("data/minecraft/recipe/yes.json"),
                file(r#"[{"type":"neoforge:mod_loaded","modid":"mymod"}]"#, "yes"),
            )
            .unwrap();
            fs::write(
                root.join("data/minecraft/recipe/no.json"),
                file(r#"[{"type":"neoforge:mod_loaded","modid":"ic2"}]"#, "no"),
            )
            .unwrap();
            fs::write(
            root.join("data/minecraft/recipe/inverted.json"),
            file(
                r#"[{"type":"neoforge:not","value":{"type":"neoforge:mod_loaded","modid":"ic2"}}]"#,
                "inverted",
            ),
        )
        .unwrap();
            let items = Items::for_tests(HashMap::new());
            let recipes = Recipes::load(
                &root,
                &items,
                &PackOverlay::NONE,
                &crate::test_resources::server_load(),
            )
            .unwrap();
            let ids = &recipes.by_type["mymod:crusher"];
            assert_eq!(
                ids.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
                ["minecraft:inverted", "minecraft:yes"]
            );
            // A pack's gated file answers the same gate.
            let packs = [(
                "recipe/minecraft:pack_yes".to_owned(),
                vec![file(r#"[{"type":"neoforge:true"}]"#, "pack_yes")],
            )];
            let recipes = Recipes::load(
                &root,
                &items,
                &PackOverlay::new(&packs),
                &crate::test_resources::server_load(),
            )
            .unwrap();
            let ids = &recipes.by_type["mymod:crusher"];
            assert!(ids.iter().any(|r| r.id == "minecraft:pack_yes"));
            let _ = fs::remove_dir_all(&root);
        });
    }
    /// A pack's recipe filter removes a recipe and swaps a mod recipe's input
    /// in the loaded tables, after the packs are merged.
    #[test]
    fn recipe_filters_remove_and_swap() {
        mod_platform::testing::with_recipe_types(&["mymod:crusher"], || {
            let root = std::env::temp_dir().join(format!("horizon-filters-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
            let crusher = |input: &str| {
                format!(
                    r#"{{"type":"mymod:crusher","input":"{input}","result":{{"id":"mymod:dust"}}}}"#
                )
                .into_bytes()
            };
            fs::write(
                root.join("data/minecraft/recipe/iron.json"),
                crusher("minecraft:iron_ingot"),
            )
            .unwrap();
            fs::write(
                root.join("data/minecraft/recipe/gold.json"),
                crusher("minecraft:gold_ingot"),
            )
            .unwrap();
            let filter = br##"{"filters":[
            {"id":"minecraft:gold","remove":true},
            {"type":"mymod:*","replace_input":{"from":"minecraft:iron_ingot","to":"#c:ingots/iron"}}
        ]}"##;
            let packs = [("recipe_filter/pack:f".to_owned(), vec![filter.to_vec()])];
            let items = Items::for_tests(HashMap::new());
            let recipes = Recipes::load(
                &root,
                &items,
                &PackOverlay::new(&packs),
                &crate::test_resources::server_load(),
            )
            .unwrap();
            let crushed = &recipes.by_type["mymod:crusher"];
            assert_eq!(
                crushed.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
                ["minecraft:iron"]
            );
            assert_eq!(crushed[0].json["input"], "#c:ingots/iron");
            let _ = fs::remove_dir_all(&root);
        });
    }
    #[test]
    fn cook_finds_the_first_recipe_the_scan_finds() {
        let recipes = cooking_book();
        for kind in [
            "smelting",
            "blasting",
            "smoking",
            "campfire_cooking",
            "other",
        ] {
            for n in 0..420 {
                let stack = ItemStack::new(&format!("minecraft:item_{n}"), 1);
                let a = recipes.cook(lc(), kind, &stack).map(|c| &c.id);
                let b = recipes.cook_scan(lc(), kind, &stack).map(|c| &c.id);
                assert_eq!(a, b, "{kind} item_{n}");
            }
        }
    }
    /// A furnace's recipe lookup, once per lit furnace per tick.
    #[test]
    #[ignore]
    fn cook_cost() {
        let recipes = cooking_book();
        let stacks: Vec<ItemStack> = (0..1000)
            .map(|n| ItemStack::new(&format!("minecraft:item_{}", n % 400), 1))
            .collect();
        let t = std::time::Instant::now();
        let a = stacks
            .iter()
            .filter(|s| recipes.cook_scan(lc(), "smelting", s).cloned().is_some())
            .count();
        let before = t.elapsed().as_secs_f64() * 1e3;
        recipes.cook(lc(), "smelting", &stacks[0]);
        let t = std::time::Instant::now();
        let b = stacks
            .iter()
            .filter(|s| recipes.cook(lc(), "smelting", s).is_some())
            .count();
        let after = t.elapsed().as_secs_f64() * 1e3;
        assert_eq!(a, b);
        println!("1000 furnace lookups (scan and clone -> index): {before:.3} ms -> {after:.3} ms");
    }
    fn run(special: &Special, cells: &[ItemStack]) -> Option<ItemStack> {
        run_in(lc(), special, cells)
    }
    fn run_in(context: &LoopContext, special: &Special, cells: &[ItemStack]) -> Option<ItemStack> {
        let recipes = Recipes {
            mod_read_only: Vec::new(),
            mod_crafting: false,
            crafting: Vec::new().into(),
            cooking: Vec::new().into(),
            by_type: HashMap::new(),
            meta: HashMap::new(),
            items: Default::default(),
            dye_items: Default::default(),
            prototypes: Default::default(),
            curses: HashSet::new(),
            cook_index: Default::default(),
            property_additions: PropertyAdditions::default(),
        };
        let ctx = Context {
            recipes: &recipes,
            context,
            map_scale: &|_| None,
        };
        let mut grid: Vec<Option<ItemStack>> = cells.iter().cloned().map(Some).collect();
        grid.resize(9, None);
        let input = Input::of(&grid, 3)?;
        let stacks = InputStacks::from_input(&input);
        special
            .matches(&ctx, &input, stacks.as_slice())
            .then(|| special.assemble(&ctx, &input, stacks.as_slice()))
            .flatten()
    }
    #[test]
    fn banner_duplicate_copies_the_patterns_of_the_same_colour() {
        let recipe = Special::BannerDuplicate {
            banner: ingredient(&["minecraft:white_banner"]),
            result: Template::parse(&serde_json::json!("minecraft:white_banner")).unwrap(),
        };
        let source = patterned("minecraft:white_banner");
        let blank = ItemStack::new("minecraft:white_banner", 1);
        let out = run(&recipe, &[source.clone(), blank.clone()]).expect("copy");
        assert_eq!(out.data().unwrap().banner_patterns.len(), 1);
        // Two blanks, or two patterned banners, do not match.
        assert!(run(&recipe, &[blank.clone(), blank.clone()]).is_none());
        assert!(run(&recipe, &[source.clone(), source.clone()]).is_none());
        // Another colour is not in the recipe's ingredient.
        let other = ItemStack::new("minecraft:red_banner", 1);
        assert!(run(&recipe, &[source, other]).is_none());
    }
    #[test]
    fn imbue_copies_only_the_effective_potion_contents() {
        let mut recipes = Recipes::empty();
        let empty = Tag::Compound(Default::default());
        let key = JavaString::from("minecraft:potion_contents");
        for item in ["minecraft:lingering_potion", "minecraft:tipped_arrow"] {
            Arc::make_mut(&mut recipes.prototypes).insert(
                item.to_owned(),
                [(key.clone(), empty.clone())].into_iter().collect(),
            );
        }
        recipes.crafting.push((
            "tipped_arrow".into(),
            Recipe::Special(Special::Imbue {
                source: ingredient(&["minecraft:lingering_potion"]),
                material: ingredient(&["minecraft:arrow"]),
                result: Template::parse(
                    &serde_json::json!({"id":"minecraft:tipped_arrow","count":8}),
                )
                .unwrap(),
            }),
        ));
        let cases = [
            (r#"{}"#, r#"{}"#),
            (
                r#"{"minecraft:potion_contents":{potion:"minecraft:healing"}}"#,
                r#"{"minecraft:potion_contents":{potion:"minecraft:healing"}}"#,
            ),
            (
                r#"{"minecraft:potion_contents":{custom_color:1234,custom_effects:[{id:"minecraft:speed",amplifier:1,duration:200}]}}"#,
                r#"{"minecraft:potion_contents":{custom_color:1234,custom_effects:[{id:"minecraft:speed",amplifier:1b,duration:200,show_icon:1b}]}}"#,
            ),
            (
                r#"{"minecraft:potion_contents":{potion:"minecraft:healing",custom_color:1234,custom_name:"horizon_test",custom_effects:[{id:"minecraft:speed",amplifier:1,duration:200}]},"minecraft:custom_name":"Do not copy"}"#,
                r#"{"minecraft:potion_contents":{potion:"minecraft:healing",custom_color:1234,custom_name:"horizon_test",custom_effects:[{id:"minecraft:speed",amplifier:1b,duration:200,show_icon:1b}]}}"#,
            ),
            (r#"{"minecraft:potion_contents":{}}"#, r#"{}"#),
            (
                r#"{"!minecraft:potion_contents":{}}"#,
                r#"{"!minecraft:potion_contents":{}}"#,
            ),
            (r#"{"minecraft:custom_name":"Do not copy"}"#, r#"{}"#),
        ];
        let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
        let make = |components: &str| {
            let (damage, extra) = crate::item_data::decode_components(Some(&parse(components)));
            let mut cells = vec![Some(ItemStack::new("minecraft:arrow", 1)); 9];
            cells[4] = Some(ItemStack {
                damage,
                extra,
                ..ItemStack::new("minecraft:lingering_potion", 1)
            });
            cells
        };
        for (source, expected) in cases {
            let cells = make(source);
            let (id, made) = recipes.find_outcome(lc(), &cells, 3).unwrap();
            let made = made.unwrap();
            assert_eq!(id, "tipped_arrow");
            assert_eq!((&*made.item, made.count), ("minecraft:tipped_arrow", 8));
            assert_eq!(
                crate::item_data::encode_components(&made).unwrap_or_else(|| empty.clone()),
                parse(expected),
                "source: {source}"
            );
        }
        // A prototype value is copied even when the source has no patch.
        let Tag::Compound(mut prototype) =
            parse(r#"{"minecraft:potion_contents":{potion:"minecraft:healing"}}"#)
        else {
            unreachable!()
        };
        Arc::make_mut(&mut recipes.prototypes)
            .insert("minecraft:lingering_potion".into(), prototype.clone());
        let (_, made) = recipes.find_outcome(lc(), &make("{}"), 3).unwrap();
        assert_eq!(
            crate::item_data::encode_components(&made.unwrap()),
            Some(Tag::Compound(prototype.clone()))
        );
        // Explicit empty and removal each override a nonempty source prototype.
        let (_, made) = recipes
            .find_outcome(lc(), &make(r#"{"minecraft:potion_contents":{}}"#), 3)
            .unwrap();
        assert_eq!(crate::item_data::encode_components(&made.unwrap()), None);
        let (_, made) = recipes
            .find_outcome(lc(), &make(r#"{"!minecraft:potion_contents":{}}"#), 3)
            .unwrap();
        assert_eq!(
            crate::item_data::encode_components(&made.unwrap()),
            Some(parse(r#"{"!minecraft:potion_contents":{}}"#))
        );
        // Unlike an effective empty PotionContents, no component at all removes it.
        prototype.remove(&key);
        Arc::make_mut(&mut recipes.prototypes)
            .insert("minecraft:lingering_potion".into(), prototype);
        let (_, made) = recipes.find_outcome(lc(), &make("{}"), 3).unwrap();
        assert_eq!(
            crate::item_data::encode_components(&made.unwrap()),
            Some(parse(r#"{"!minecraft:potion_contents":{}}"#))
        );
    }
    #[test]
    fn imbue_preserves_unrelated_result_component_overrides() {
        let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
        let key = JavaString::from("minecraft:potion_contents");
        let water = parse(r#"{potion:"minecraft:water"}"#);
        let cases = [
            (
                serde_json::json!({"id":"minecraft:shield","components":{
                    "minecraft:banner_patterns":[],
                    "minecraft:potion_contents":{"potion":"minecraft:poison"},
                    "minecraft:damage":3,
                }}),
                r#"{"minecraft:banner_patterns":[{pattern:"minecraft:cross",color:"red"}]}"#,
                "minecraft:banner_patterns",
                Tag::List(Vec::new()),
                3,
                None,
            ),
            (
                serde_json::json!({"id":"minecraft:filled_map","components":{
                    "minecraft:map_decorations":{},
                    "minecraft:potion_contents":{"potion":"minecraft:poison"},
                    "minecraft:map_post_processing":"scale",
                }}),
                r#"{"minecraft:map_decorations":{a:{type:"minecraft:mansion",x:10.5d,z:-20.0d,rotation:90.0f}}}"#,
                "minecraft:map_decorations",
                Tag::Compound(Default::default()),
                0,
                Some(1),
            ),
        ];
        for (result, defaults, marker, empty, damage, post_processing) in cases {
            let result = Template::parse(&result).unwrap();
            let item = result.item.as_deref().unwrap().to_owned();
            let mut recipes = Recipes::empty();
            let Tag::Compound(mut prototype) = parse(defaults) else {
                unreachable!()
            };
            prototype.insert(key.clone(), water.clone());
            Arc::make_mut(&mut recipes.prototypes).insert(item.clone(), prototype);
            Arc::make_mut(&mut recipes.prototypes).insert(
                "minecraft:lingering_potion".into(),
                [(key.clone(), water.clone())].into_iter().collect(),
            );
            // The context-free result template keeps an explicit empty patch
            // against a custom, nonempty prototype.
            assert_eq!(result.create().data().unwrap().other(marker), Some(&empty));
            recipes.crafting.push((
                "imbue".into(),
                Recipe::Special(Special::Imbue {
                    source: ingredient(&["minecraft:lingering_potion"]),
                    material: ingredient(&["minecraft:arrow"]),
                    result,
                }),
            ));
            for source_patch in [
                r#"{"minecraft:potion_contents":{potion:"minecraft:healing"}}"#,
                r#"{"minecraft:potion_contents":{}}"#,
                r#"{"!minecraft:potion_contents":{}}"#,
                r#"{}"#,
            ] {
                let (source_damage, extra) =
                    crate::item_data::decode_components(Some(&parse(source_patch)));
                let source = ItemStack {
                    damage: source_damage,
                    extra,
                    ..ItemStack::new("minecraft:lingering_potion", 1)
                };
                let expected = crate::item_data::effective_components(
                    &source,
                    recipes.prototypes.get("minecraft:lingering_potion"),
                );
                let mut cells = vec![Some(ItemStack::new("minecraft:arrow", 1)); 9];
                cells[4] = Some(source);
                let (_, made) = recipes.find_outcome(lc(), &cells, 3).unwrap();
                let made = made.unwrap();
                assert_eq!(
                    (&*made.item, made.count, made.damage),
                    (item.as_str(), 1, damage)
                );
                let data = made.data().unwrap();
                // Inspect the lossless live patch: encode_components would
                // itself elide the explicit empty vanilla prototype marker.
                assert_eq!(data.other(marker), Some(&empty), "{item}, {source_patch}");
                assert_eq!(data.map_post_processing, post_processing);
                let effective =
                    crate::item_data::effective_components(&made, recipes.prototypes.get(&item));
                assert_eq!(
                    effective.get(&key),
                    expected.get(&key),
                    "{item}, {source_patch}"
                );
            }
        }
    }
    #[test]
    fn shield_decoration_replaces_component_removals() {
        let recipe = Special::ShieldDecoration {
            banner: ingredient(&["minecraft:red_banner"]),
            target: ingredient(&["minecraft:shield"]),
            result: Template::parse(&serde_json::json!({"id":"minecraft:shield","components":{"!minecraft:base_color":{},"!minecraft:banner_patterns":{}}})).unwrap(),
        };
        let out = run(
            &recipe,
            &[
                patterned("minecraft:red_banner"),
                ItemStack::new("minecraft:shield", 1),
            ],
        )
        .unwrap();
        let patch = crate::item_data::encode_components(&out).unwrap();
        assert_eq!(
            patch.get("minecraft:base_color"),
            Some(&Tag::String("red".into()))
        );
        assert!(patch.get("minecraft:banner_patterns").is_some());
        assert!(patch.get("!minecraft:base_color").is_none());
        assert!(patch.get("!minecraft:banner_patterns").is_none());
    }
    #[test]
    fn shield_decoration_needs_a_bare_shield() {
        let recipe = Special::ShieldDecoration {
            banner: ingredient(&["minecraft:red_banner"]),
            target: ingredient(&["minecraft:shield"]),
            result: Template::parse(&serde_json::json!("minecraft:shield")).unwrap(),
        };
        let banner = patterned("minecraft:red_banner");
        let shield = ItemStack::new("minecraft:shield", 1);
        let out = run(&recipe, &[banner.clone(), shield]).expect("decorated");
        let data = out.data().unwrap();
        assert_eq!(data.base_color.as_deref(), Some("red"));
        assert_eq!(data.banner_patterns.len(), 1);
        // A shield that already has patterns cannot be decorated again.
        assert!(run(&recipe, &[banner, out]).is_none());
    }
    #[test]
    fn shield_decoration_of_a_broken_shield_makes_nothing() {
        let recipe = Special::ShieldDecoration {
            banner: ingredient(&["minecraft:red_banner"]),
            target: ingredient(&["minecraft:shield"]),
            result: Template::parse(&serde_json::json!("minecraft:shield")).unwrap(),
        };
        let banner = patterned("minecraft:red_banner");
        let mut shield = ItemStack::new("minecraft:shield", 1);
        shield.damage = 5;
        shield
            .data_mut()
            .other
            .push(("minecraft:max_damage".to_owned(), Tag::Int(5)));
        // ItemStackTemplate.validateStrict rejects the broken result stack.
        assert!(run(&recipe, &[banner.clone(), shield.clone()]).is_none());
        // One short of broken decorates.
        shield.damage = 4;
        assert!(run(&recipe, &[banner, shield]).is_some());
    }
    /// `ItemStack.validateStrict` asks the stack for its limit, not the item. A mod that lets
    /// menus hold 99 of everything changes nothing.
    #[test]
    fn copies_past_the_stack_limit_of_the_original_make_nothing() {
        use crate::native_client_hooks::test_hooks;
        test_hooks::install();
        let menus_hold_99 = test_hooks::answering("max_stack_size", "99");
        let template = |id: &str| Template::parse(&serde_json::json!(id)).unwrap();
        let books = Special::BookCloning {
            source: ingredient(&["minecraft:written_book"]),
            material: ingredient(&["minecraft:writable_book"]),
            min: 0,
            max: 1,
            result: template("minecraft:written_book"),
        };
        let maps = Special::Transmute {
            input: ingredient(&["minecraft:filled_map"]),
            material: ingredient(&["minecraft:map"]),
            min: 1,
            max: 8,
            add_count: true,
            result: template("minecraft:filled_map"),
        };
        // Without a limit, the original has had the component removed.
        let copies = |recipe, original: &str, blank: &str, limit: Option<i32>, blanks| {
            let mut original = ItemStack::new(original, 1);
            let data = original.data_mut();
            data.written = Some(Default::default());
            data.other.push(match limit {
                Some(limit) => ("minecraft:max_stack_size".to_owned(), Tag::Int(limit)),
                None => {
                    let id = "!minecraft:max_stack_size".to_owned();
                    (id, Tag::Compound(Default::default()))
                }
            });
            let mut cells = vec![ItemStack::new(blank, 1); blanks];
            cells.push(original);
            run_in(&menus_hold_99, recipe, &cells).map(|made| made.count)
        };
        let book = |limit, blanks| {
            let (written, blank) = ("minecraft:written_book", "minecraft:writable_book");
            copies(&books, written, blank, limit, blanks)
        };
        assert_eq!(book(Some(1), 1), Some(1));
        assert_eq!(book(Some(1), 2), None);
        assert_eq!(book(Some(2), 2), Some(2));
        assert_eq!(book(None, 2), None);
        let map = |limit, blanks| {
            copies(
                &maps,
                "minecraft:filled_map",
                "minecraft:map",
                limit,
                blanks,
            )
        };
        assert_eq!(map(Some(1), 1), None);
        assert_eq!(map(Some(2), 1), Some(2));
        assert_eq!(map(Some(2), 2), None);
        assert_eq!(map(None, 1), None);
    }
    #[test]
    fn shapeless_matching_assigns_each_stack_one_ingredient() {
        let any = ingredient(&["a", "b"]);
        let only_a = ingredient(&["a"]);
        let (a, b) = (ItemStack::new("a", 1), ItemStack::new("b", 1));
        // Greedy matching would give `a` to the first ingredient and fail.
        assert!(matches_all(lc(), &[any.clone(), only_a.clone()], &[&a, &b]));
        assert!(!matches_all(lc(), &[only_a.clone(), only_a], &[&a, &b]));
        assert!(!matches_all(lc(), &[any], &[&a, &b]));
    }
    #[test]
    fn dyes_blend_like_dyed_item_color() {
        // One red dye on an undyed item gives the dye's own colour.
        assert_eq!(apply_dyes(None, &[14]), 0xB02E26);
    }
    #[test]
    fn borrowed_input_trims_bounds_and_supports_rectangular_and_large_grids() {
        let s = |id: &str| ItemStack::new(id, 1);
        // 3x3 grid with items at (2, 1) and (1, 2): bounding box is left=1, top=1, 2x2.
        let mut grid = vec![None; 9];
        grid[5] = Some(s("a"));
        grid[7] = Some(s("b"));
        let input = Input::of(&grid, 3).unwrap();
        assert_eq!(
            (input.left, input.top, input.width, input.height),
            (1, 1, 2, 2)
        );
        assert_eq!(input.count(), 2);
        assert!(input.get(0, 0).is_none());
        assert_eq!(input.get(1, 0).map(|x| &*x.item), Some("a"));
        assert_eq!(input.get(0, 1).map(|x| &*x.item), Some("b"));
        assert!(input.get(1, 1).is_none());
        // Out-of-bounds coordinates return None rather than wrapping into another row.
        assert!(input.get(2, 0).is_none());
        assert!(input.get(0, 2).is_none());
        let order: Vec<&str> = input.iter_stacks().map(|x| &*x.item).collect();
        assert_eq!(order, ["a", "b"]);
        assert_eq!(
            input.stacks().iter().map(|x| &*x.item).collect::<Vec<_>>(),
            order
        );

        // Rectangular 2x3 view inside a stride-3 grid ignores items outside the 2-wide region.
        let rect = Input::of_rect(&grid, 3, 2, 3).unwrap();
        assert_eq!((rect.left, rect.top, rect.width, rect.height), (1, 2, 1, 1));
        assert_eq!(rect.count(), 1);
        assert_eq!(rect.get(0, 0).map(|x| &*x.item), Some("b"));

        // Large 4x4 grid (>9 occupied slots) uses the heap fallback cleanly.
        let large: Vec<Option<ItemStack>> = (0..16)
            .map(|i| (i < 12).then(|| s(&format!("item_{i}"))))
            .collect();
        let big = Input::of(&large, 4).unwrap();
        assert_eq!(big.count(), 12);
        let big_stacks = InputStacks::from_input(&big);
        assert_eq!(big_stacks.as_slice().len(), 12);
        let ings: Vec<Ingredient> = (0..12)
            .rev()
            .map(|i| ingredient(&[&format!("item_{i}")]))
            .collect();
        assert!(matches_all(lc(), &ings, big_stacks.as_slice()));
    }
}

#[cfg(test)]
mod crafting_remainder_tests {
    use super::*;
    #[test]
    fn crafting_remainder_book_copy_preserves_generation_and_components() {
        let mut recipes = Recipes::empty();
        recipes.crafting.push((
            "copy".into(),
            Recipe::Special(Special::BookCloning {
                source: Ingredient::of(vec!["minecraft:written_book".into()]),
                material: Ingredient::of(vec!["minecraft:writable_book".into()]),
                min: 1,
                max: 2,
                result: Template {
                    item: Some("minecraft:written_book".into()),
                    count: 1,
                    damage: 0,
                    extra: None,
                    components: None,
                },
            }),
        ));
        let mut book = ItemStack::new("minecraft:written_book", 1);
        book.data_mut().written = Some(crate::item_data::WrittenBook {
            title: "Original".into(),
            author: "Author".into(),
            generation: 1,
            pages: vec!["page".into()],
            ..Default::default()
        });
        let grid = [
            Some(book.clone()),
            Some(ItemStack::new("minecraft:writable_book", 1)),
            None,
            None,
        ];
        let calls = std::cell::Cell::new(0);
        let ctx = crate::test_resources::server_loop_context();
        let remainder = recipes.remainders(ctx, "copy", &grid, 2, &|_| {
            calls.set(calls.get() + 1);
            None
        });
        assert_eq!(calls.get(), 1, "source book copy ends search");
        assert_eq!(remainder, vec![Some(book), None, None, None]);
        let written = remainder[0]
            .as_ref()
            .unwrap()
            .data()
            .unwrap()
            .written
            .as_ref()
            .unwrap();
        assert_eq!(written.generation, 1);
        assert_eq!(written.pages, ["page"]);
    }

    #[test]
    fn multiple_invalid_recipe_types_are_reported_together() {
        let context = horizon_world::native_load_context::LoadContext::new(
            horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
            Arc::new(horizon_world::native_load_context::LoadInputs::new(
                Default::default(),
                Default::default(),
            )),
            [],
        );
        let sources = vec![
            (
                "alpha:bad_one".to_owned(),
                serde_json::json!({"type": "minecraft:unknown_one"}),
            ),
            (
                "alpha:good".to_owned(),
                serde_json::json!({"type": "minecraft:crafting_shapeless"}),
            ),
            (
                "beta:bad_two".to_owned(),
                serde_json::json!({"type": "minecraft:unknown_two"}),
            ),
        ];
        let err = ResolvedSources::resolve(sources, &context)
            .err()
            .expect("expected combined recipe error")
            .to_string();
        assert!(err.contains("alpha/recipe/bad_one.json"), "{err}");
        assert!(err.contains("minecraft:unknown_one"), "{err}");
        assert!(err.contains("beta/recipe/bad_two.json"), "{err}");
        assert!(err.contains("minecraft:unknown_two"), "{err}");

        let resolved = ResolvedSources {
            recipes: vec![
                ResolvedRecipe {
                    name: "alpha:bad_one".into(),
                    file: Arc::new(serde_json::json!({"type": "minecraft:unknown_one"})),
                    resolved: Arc::new(serde_json::json!({"type": "minecraft:unknown_one"})),
                },
                ResolvedRecipe {
                    name: "beta:bad_two".into(),
                    file: Arc::new(serde_json::json!({"type": "minecraft:unknown_two"})),
                    resolved: Arc::new(serde_json::json!({"type": "minecraft:unknown_two"})),
                },
            ],
            ..ResolvedSources::default()
        };
        let items = Items::for_tests(HashMap::new());
        let err =
            Recipes::from_resolved(&std::env::temp_dir(), &items, &PackOverlay::NONE, &resolved)
                .err()
                .expect("expected combined recipe error")
                .to_string();
        assert!(err.contains("alpha/recipe/bad_one.json"), "{err}");
        assert!(err.contains("beta/recipe/bad_two.json"), "{err}");
    }
}

#[cfg(test)]
mod shared_file_tests {
    use super::*;

    /// A second load shares an unchanged file, and keeps its own when it differs.
    #[test]
    fn loads_share_unchanged_recipe_files() {
        let first = shared_file(serde_json::json!({"type": "a"}));
        let same = shared_file(serde_json::json!({"type": "a"}));
        let other = shared_file(serde_json::json!({"type": "b"}));
        assert!(Arc::ptr_eq(&first, &same));
        assert_eq!((&first["type"], &other["type"]), (&"a".into(), &"b".into()));
        let zero = shared_file(serde_json::json!({"seconds": [0.0]}));
        let negative = shared_file(serde_json::json!({"seconds": [-0.0]}));
        assert!(!Arc::ptr_eq(&zero, &negative));
        assert!(Arc::ptr_eq(&zero, &shared_file((*zero).clone())));
        assert!(Arc::ptr_eq(&negative, &shared_file((*negative).clone())));
    }

    #[test]
    fn a_reload_can_return_to_a_still_live_recipe() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("data/minecraft/recipe")).unwrap();
        let context = crate::test_resources::server_load();
        let load = |result: &str| {
            let recipe = serde_json::json!({
                "type": "minecraft:crafting_shapeless",
                "ingredients": ["minecraft:stone"],
                "result": {"id": result},
            });
            let overlay = PackOverlay {
                files: &[(
                    "recipe/example:sample".into(),
                    vec![recipe.to_string().into_bytes()],
                )],
                ..PackOverlay::NONE
            };
            ResolvedSources::load(root.path(), &overlay, &context).unwrap()
        };
        let window = load("example:original");
        let server = load("example:replacement");
        let reload = load("example:original");
        assert_eq!(
            server.recipes[0].resolved["result"]["id"],
            "example:replacement"
        );
        assert_eq!(
            window.recipes[0].resolved["result"]["id"],
            "example:original"
        );
        assert!(Arc::ptr_eq(
            &window.recipes[0].file,
            &reload.recipes[0].file
        ));
        let released = Arc::downgrade(&server.recipes[0].file);
        drop(server);
        assert!(released.upgrade().is_none());
    }
}
