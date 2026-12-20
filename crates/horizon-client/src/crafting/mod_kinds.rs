//! Registered serializer resolution, fatal unknown IDs of code mods and shared grid dispatch.
use super::*;
use horizon_items::recipe_sources::source_path;
use mod_api::{CraftingGrid, CraftingRecipeValue, RecipeOwner};
use std::result::Result;

#[derive(Clone)]
pub struct ModRecipe {
    pub serializer: String,
    handler: RecipeOwner,
    value: CraftingRecipeValue,
}
impl std::fmt::Debug for ModRecipe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModRecipe")
            .field("serializer", &self.serializer)
            .finish_non_exhaustive()
    }
}

/// What a recipe file's `type` resolves to before the file is parsed.
/// `Debug` is for the tests' `unwrap_err`, which reads the reason a type is refused.
#[derive(Debug)]
pub enum Reading {
    /// A registered reader: the file is read as this recipe type.
    Type(String),
    /// Nothing loaded here reads it: a carried content mod's own type.
    Unread,
}
/// Resolve the file's serializer before parsing, after source conditions have run.
/// A namespace code owns must have registered its serializer; a carried content
/// mod's own stays unread.
pub fn recipe_type(file: &str, serializer: &str) -> Result<Reading, String> {
    if super::VANILLA_RECIPE_SERIALIZERS.contains(&serializer) {
        return Ok(Reading::Type(
            if serializer.starts_with("minecraft:crafting_") {
                "minecraft:crafting"
            } else if serializer.starts_with("minecraft:smithing_") {
                "minecraft:smithing"
            } else {
                serializer
            }
            .into(),
        ));
    }
    if let Some((recipe_type, _)) = mod_api::__private::parts_installation::recipe_owner(serializer)
    {
        return Ok(Reading::Type(recipe_type));
    }
    let (namespace, _) = serializer
        .split_once(':')
        .unwrap_or(("minecraft", serializer));
    if namespace == "minecraft"
        || mod_api::__private::installed_code_ids().any(|id| id == namespace)
    {
        return Err(format!(
            "recipe {}, unregistered recipe serializer {serializer}",
            source_path(file)
        ));
    }
    Ok(Reading::Unread)
}

#[cfg(test)]
pub(super) fn load(file: &str, json: &Value) -> Option<Recipe> {
    decode(file, json).map(Recipe::Mod)
}
pub(super) fn decode(file: &str, json: &Value) -> Option<ModRecipe> {
    decode_reported(&source_path(file), json, &mut |message| {
        log::error!("{message}")
    })
}
#[cfg(test)]
fn load_reported(file: &str, json: &Value, report: &mut dyn FnMut(String)) -> Option<Recipe> {
    decode_reported(file, json, report).map(Recipe::Mod)
}
fn decode_reported(file: &str, json: &Value, report: &mut dyn FnMut(String)) -> Option<ModRecipe> {
    let kind = json["type"].as_str()?;
    let (_, handler) = mod_api::__private::parts_installation::recipe_owner(kind)?;
    let mut object = json.as_object()?.clone();
    object.remove("type");
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        handler.decode(&Value::Object(object).to_string())
    }))
    .unwrap_or_else(|_| Err("serializer panicked".into()));
    let decoded = decoded.and_then(|value| {
        if value.bytes.len() <= 1024 * 1024 {
            Ok(value)
        } else {
            Err("decoded value exceeds 1 MiB".into())
        }
    });
    match decoded {
        Ok(value) => Some(ModRecipe {
            serializer: kind.into(),
            handler,
            value,
        }),
        Err(error) => {
            report(format!("recipe {file}, crafting kind {kind}: {error}"));
            None
        }
    }
}
fn snapshot(grid: &[Option<ItemStack>], size: usize) -> Option<CraftingGrid> {
    snapshot_dimensions(grid, size, size, size)
}
fn snapshot_dimensions(
    grid: &[Option<ItemStack>],
    size: usize,
    width: usize,
    height: usize,
) -> Option<CraftingGrid> {
    if !(1..=3).contains(&width) || !(1..=3).contains(&height) {
        return None;
    }
    let cells = (0..height)
        .flat_map(|y| (0..width).map(move |x| y * size + x))
        .map(|i| match grid.get(i)? {
            Some(stack) => to_api(stack).map(Some),
            None => Some(None),
        })
        .collect::<Option<Vec<_>>>()?;
    CraftingGrid::new(width as u32, height as u32, cells).ok()
}

fn to_api(stack: &ItemStack) -> Option<mod_api::ItemStack> {
    let key = mod_api::__private::item_key(&stack.item)?;
    let mut out = mod_api::ItemStack::new(key, stack.count)?;
    if stack.carries_component(None, "minecraft:damage") {
        out.set_damage(stack.damage);
    }
    if let Some(Tag::Compound(patch)) = crate::item_data::encode_extra_components(stack) {
        out.set_components(patch).ok()?;
    }
    Some(out)
}
fn from_api(stack: mod_api::ItemStack) -> Option<ItemStack> {
    let item = mod_api::__private::item_key_id(stack.item())?;
    if stack.count() > 99 {
        return None;
    }
    let mut patch = stack.components().map(|p| p.as_nbt().clone());
    if stack.damage_component() == Some(0) {
        patch
            .get_or_insert_with(Default::default)
            .insert("minecraft:damage".into(), Tag::Int(0));
    }
    let patch = patch.map(Tag::Compound);
    let (_, extra) = crate::item_data::decode_components(patch.as_ref());
    Some(ItemStack {
        stack_id: horizon_core::provenance::StackId::NONE,
        item: item.into(),
        count: stack.count(),
        damage: stack.damage(),
        extra,
    })
}
struct RemainderView<'a> {
    loop_view: mod_api::OwningLoop<'a>,
    grid: &'a [Option<ItemStack>],
    size: usize,
    width: usize,
    height: usize,
    default: &'a dyn Fn(&ItemStack) -> Option<ItemStack>,
}
impl mod_api::LoopContext for RemainderView<'_> {
    fn mod_recipe_property_contains(&self, set: &str, item: mod_api::ItemKey) -> bool {
        self.loop_view.mod_recipe_property_contains(set, item)
    }
    fn side(&self) -> mod_api::LoopSide {
        self.loop_view.side()
    }
    fn registry(&self, name: &str) -> Option<Arc<[String]>> {
        self.loop_view.registry(name)
    }
    fn setting(&self, mod_id: &str, key: &str) -> Option<String> {
        self.loop_view.setting(mod_id, key)
    }
    fn mods(&self) -> mod_api::LoadedMods {
        self.loop_view.mods()
    }
    fn is_in_tag(&self, item: mod_api::ItemKey, tag: mod_api::TagKey) -> Option<bool> {
        self.loop_view.is_in_tag(item, tag)
    }
    fn item_count(&self, tag: mod_api::TagKey) -> Option<usize> {
        self.loop_view.item_count(tag)
    }
    fn item_at(&self, tag: mod_api::TagKey, index: usize) -> Option<mod_api::ItemKey> {
        self.loop_view.item_at(tag, index)
    }
}
impl mod_api::CraftingRemainders for RemainderView<'_> {
    fn default_remainder(&self, cell: usize) -> Option<mod_api::ItemStack> {
        if cell >= self.width * self.height {
            return None;
        }
        let at = (cell / self.width) * self.size + (cell % self.width);
        let stack = self.grid.get(at)?.as_ref()?;
        let remainder = (self.default)(stack)?;
        to_api(&remainder)
    }
}

impl ModRecipe {
    pub fn assemble(
        &self,
        context: &LoopContext,
        grid: &[Option<ItemStack>],
        size: usize,
    ) -> Option<Option<ItemStack>> {
        self.assemble_owned(context, snapshot(grid, size)?)
    }
    fn assemble_owned(
        &self,
        context: &LoopContext,
        input: CraftingGrid,
    ) -> Option<Option<ItemStack>> {
        let reader = horizon_client_render::api_context::LoopReader(context);
        let view = reader.context();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.handler
                .matches(&view, &self.value, input.clone())
                .then(|| {
                    self.handler
                        .assemble(&view, &self.value, input)
                        .and_then(from_api)
                })
        }))
        .ok()
        .flatten()
    }
    pub fn remainders(
        &self,
        context: &LoopContext,
        grid: &[Option<ItemStack>],
        size: usize,
        default: &dyn Fn(&ItemStack) -> Option<ItemStack>,
    ) -> Option<Vec<Option<ItemStack>>> {
        let input = snapshot(grid, size)?;
        let reader = horizon_client_render::api_context::LoopReader(context);
        let view = RemainderView {
            loop_view: reader.context(),
            grid,
            size,
            width: size,
            height: size,
            default,
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.handler.remaining_items(&view, &self.value, input)
        }))
        .ok()
        .flatten()?;
        if result.len() != size * size {
            return None;
        }
        result
            .into_iter()
            .map(|cell| match cell {
                Some(stack) => from_api(stack).map(Some),
                None => Some(None),
            })
            .collect()
    }
    pub fn written(&self) -> Result<String, String> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.handler.write(&self.value)
        }))
        .unwrap_or_else(|_| Err("serializer panicked".into()))
    }
}

impl Recipes {
    pub fn has_mod_crafting(&self) -> bool {
        self.mod_crafting
    }
}

#[cfg(test)]
#[path = "mod_kinds_tests.rs"]
pub(crate) mod tests;

impl Recipes {
    /// `Recipe.matches` then `assemble` for one recipe against a grid already
    /// read both ways: None when it does not match, Some(None) when it matches
    /// with nothing to make.
    fn try_recipe(
        ctx: &Context,
        vanilla: Option<&Input>,
        vanilla_stacks: Option<&InputStacks>,
        mod_input: Option<&CraftingGrid>,
        recipe: &Recipe,
    ) -> Option<Option<ItemStack>> {
        match recipe {
            Recipe::Mod(recipe) => {
                mod_input.and_then(|input| recipe.assemble_owned(ctx.context, input.clone()))
            }
            _ => vanilla.zip(vanilla_stacks).and_then(|(input, stacks)| {
                Self::assemble_if_matches(ctx, input, stacks.as_slice(), recipe)
            }),
        }
    }

    /// `RecipeManager.getRecipeFor(CRAFTING, input, level, recipeHint)`: the
    /// hint (a recipe id, with or without `minecraft:`) when it matches the
    /// grid, otherwise the first match, as `find_for`.
    pub fn find_hinted(
        &self,
        context: &LoopContext,
        crafter: Crafter,
        grid: &[Option<ItemStack>],
        size: usize,
        hint: Option<&str>,
        map_scale: &dyn Fn(i32) -> Option<u8>,
    ) -> Option<(&str, ItemStack)> {
        let hinted = hint.and_then(|hint| {
            let bare = hint.strip_prefix("minecraft:").unwrap_or(hint);
            self.crafting.iter().find(|(n, _)| n == hint || n == bare)
        });
        if let Some((id, recipe)) = hinted {
            let vanilla = Input::of_rect(grid, size, size, size);
            let vanilla_stacks = vanilla.as_ref().map(InputStacks::from_input);
            let mod_input = snapshot_dimensions(grid, size, size, size);
            let ctx = Context {
                recipes: self,
                context,
                map_scale,
            };
            let result = Self::try_recipe(
                &ctx,
                vanilla.as_ref(),
                vanilla_stacks.as_ref(),
                mod_input.as_ref(),
                recipe,
            );
            if let Some(output) = result {
                return output.map(|output| (id.as_str(), output));
            }
        }
        self.find_for(context, crafter, grid, size, map_scale)
    }

    /// The first matching recipe and its assembled outcome: `Some((id, None))`
    /// when the recipe matches but assembles to nothing (`Recipe.assemble`
    /// returning `ItemStack.EMPTY`, as a validate-rejected template does),
    /// where `find_with_dimensions` collapses that to no recipe at all.
    pub fn find_outcome(
        &self,
        context: &LoopContext,
        grid: &[Option<ItemStack>],
        size: usize,
    ) -> Option<(&str, Option<ItemStack>)> {
        let vanilla = Input::of_rect(grid, size, size, size)?;
        let vanilla_stacks = InputStacks::from_input(&vanilla);
        let input = self
            .mod_crafting
            .then(|| snapshot_dimensions(grid, size, size, size))
            .flatten();
        let ctx = Context {
            recipes: self,
            context,
            map_scale: &|_| None,
        };
        for (id, recipe) in &self.crafting {
            let result = Self::try_recipe(
                &ctx,
                Some(&vanilla),
                Some(&vanilla_stacks),
                input.as_ref(),
                recipe,
            );
            if let Some(output) = result {
                return Some((id.as_str(), output));
            }
        }
        None
    }

    /// Lookup preserves the dimensions supplied to recipe_for, including rectangles.
    #[allow(clippy::too_many_arguments)]
    pub fn find_with_dimensions(
        &self,
        context: &LoopContext,
        crafter: Crafter,
        grid: &[Option<ItemStack>],
        size: usize,
        width: usize,
        height: usize,
        map_scale: &dyn Fn(i32) -> Option<u8>,
    ) -> Option<(&str, ItemStack)> {
        let vanilla = Input::of_rect(grid, size, width, height);
        if vanilla.is_none() && !self.mod_crafting {
            return None;
        }
        let vanilla_stacks = vanilla.as_ref().map(InputStacks::from_input);
        let input = self
            .mod_crafting
            .then(|| snapshot_dimensions(grid, size, width, height))
            .flatten();
        let ctx = Context {
            recipes: self,
            context,
            map_scale,
        };
        // A mod that chooses among the matches (`crafting_recipe_choice`) sees them all;
        // otherwise the first match is made, as `RecipeManager.getRecipeFor` does.
        let choosing = crate::native_client_hooks::crafting_recipe_choice_listens();
        let mut matches: Vec<(&str, ItemStack)> = Vec::new();
        for (id, recipe) in &self.crafting {
            let result = Self::try_recipe(
                &ctx,
                vanilla.as_ref(),
                vanilla_stacks.as_ref(),
                input.as_ref(),
                recipe,
            );
            match result {
                Some(Some(output)) if choosing => matches.push((id.as_str(), output)),
                Some(output) if matches.is_empty() => {
                    return output.map(|output| (id.as_str(), output));
                }
                _ => {}
            }
        }
        if matches.len() < 2 {
            return matches.pop();
        }
        let cells: Vec<Option<ItemStack>> = (0..height)
            .flat_map(|y| (0..width).map(move |x| y * size + x))
            .map(|i| grid.get(i).cloned().flatten())
            .collect();
        let recipes: Vec<String> = matches.iter().map(|(id, _)| qualified(id)).collect();
        let results: Vec<ItemStack> = matches.iter().map(|(_, output)| output.clone()).collect();
        let mut choice = 0;
        crate::native_client_hooks::crafting_recipe_choice(
            context,
            crafter,
            &cells,
            width,
            &recipes,
            &results,
            &mut choice,
        );
        let chosen = usize::try_from(choice)
            .ok()
            .filter(|&i| i < matches.len())
            .unwrap_or(0);
        Some(matches.swap_remove(chosen))
    }
}

/// The game's `crafting_recipe_choice` entry point: `choice` arrives as 0, the first match, and
/// the mods listening may set it to another of `recipes`. Asked by `find_with_dimensions` only
/// when the ingredients match more than one recipe; `player` and `crafter` say who crafts
/// (`Crafter`).
#[inline(never)]
pub fn native_crafting_recipe_choice(call: CraftingRecipeChoiceCall<'_>) {
    mod_api::dispatch_crafting_recipe_choice(
        &horizon_client_render::api_context::LoopReader(call.context).context(),
        call.values,
    );
}

/// A `crafting_recipe_choice` invocation: the loop context of the side that matches and the
/// hook's declared arguments.
#[doc(hidden)]
pub struct CraftingRecipeChoiceCall<'a> {
    pub context: &'a LoopContext,
    pub values: mod_api::__private::CraftingRecipeChoiceCall<'a>,
}

impl Recipes {
    /// Remainders for a rectangular host lookup, placed back on the padded grid.
    pub fn mod_remainders_rect(
        &self,
        context: &LoopContext,
        id: &str,
        grid: &[Option<ItemStack>],
        (size, width, height): (usize, usize, usize),
        default: &dyn Fn(&ItemStack) -> Option<ItemStack>,
    ) -> Vec<Option<ItemStack>> {
        let fallback = || {
            grid.iter()
                .map(|cell| cell.as_ref().and_then(default))
                .collect()
        };
        let Some(Recipe::Mod(recipe)) = self.recipe(id) else {
            return fallback();
        };
        let Some(input) = snapshot_dimensions(grid, size, width, height) else {
            return fallback();
        };
        let reader = horizon_client_render::api_context::LoopReader(context);
        let view = RemainderView {
            loop_view: reader.context(),
            grid,
            size,
            width,
            height,
            default,
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            recipe.handler.remaining_items(&view, &recipe.value, input)
        }))
        .ok()
        .flatten();
        let Some(result) = result.filter(|r| r.len() == width * height) else {
            return fallback();
        };
        let mut placed = vec![None; size * size];
        for (i, cell) in result.into_iter().enumerate() {
            placed[i / width * size + i % width] = match cell {
                Some(stack) => match from_api(stack) {
                    Some(stack) => Some(stack),
                    None => return fallback(),
                },
                None => None,
            };
        }
        placed
    }
}

/// The requested names that are recipe serializers of another type, each with the type it
/// reads as (`minecraft:crafting_shaped` is a `minecraft:crafting` recipe): a sync selects by
/// type, so such a name selects nothing.
pub fn serializers_asked_as_types(requested: &[String]) -> Vec<(&str, String)> {
    requested
        .iter()
        .filter_map(|name| match recipe_type("sync", name) {
            Ok(Reading::Type(kind)) if kind != *name => Some((name.as_str(), kind)),
            _ => None,
        })
        .collect()
}

/// Recipe types selected for sync; registered crafting serializers share crafting.
pub fn sync_recipe_types(requested: &[String]) -> Vec<String> {
    for (serializer, kind) in serializers_asked_as_types(requested) {
        log::warn!(
            "datapack_sync asked for {serializer}, a recipe serializer: recipe types select \
             recipes, so it selects none; ask for {kind}"
        );
    }
    let mut types = requested.to_vec();
    if !mod_api::__private::parts_installation::crafting_recipe_kinds().is_empty() {
        types.push("minecraft:crafting".into());
    }
    types.sort();
    types.dedup();
    types
}
/// Resolve file serializers to recipe types at the content transport boundary.
/// A file nothing here reads is not sent.
pub fn file_has_type(file: &Value, types: &[String]) -> bool {
    matches!(reading(file), Some(Reading::Type(kind)) if types.contains(&kind))
}
/// Whether any reader here takes the file's `type`. A file none takes is dropped by the
/// loader, so it takes no display number either.
pub fn readable(file: &Value) -> bool {
    !matches!(reading(file), Some(Reading::Unread))
}
fn reading(file: &Value) -> Option<Reading> {
    file["type"]
        .as_str()
        .and_then(|id| recipe_type("sync", id).ok())
}

#[cfg(test)]
#[path = "recipe_choice_tests.rs"]
mod recipe_choice_tests;
