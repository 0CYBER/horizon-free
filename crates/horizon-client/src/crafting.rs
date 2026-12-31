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
mod sources;
mod special;
use shapeless_matching::matches_all;
use sources::check_recipe_types;
pub(crate) use sources::{INGREDIENT_KEYS, INGREDIENT_MAPS};
pub use special::BookDisplay;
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
mod crafting_remainder_tests;
#[cfg(test)]
mod property_sets_tests;
#[cfg(test)]
mod shared_file_tests;
#[cfg(test)]
pub(crate) mod tests;
