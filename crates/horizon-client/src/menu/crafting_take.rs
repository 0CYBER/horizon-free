//! Result-slot take handling, including pre-take revalidation and remainders.
use super::*;

#[derive(Clone)]
pub(super) struct PreparedCraft {
    recipe: Option<ItemStack>,
    shown: Option<ItemStack>,
    processed_from: Option<ItemStack>,
}

impl Menu {
    /// The grid as it stands before a take, including empty cells.
    pub fn crafting_inputs(&self) -> &[Option<ItemStack>] {
        &self.state.containers[GRID]
    }

    /// Listeners start from the recipe again even if a click left the grid unchanged.
    pub fn crafting_recipe_result(&self) -> Option<&ItemStack> {
        let shown = &self.state.containers[RESULT][0];
        match &self.state.prepared_craft {
            Some(prepared) if prepared.shown == *shown => prepared.recipe.as_ref(),
            _ => shown.as_ref(),
        }
    }

    /// A blocked quick move leaves a processed map in the result slot. Retain
    /// both the recipe for validation and any listener's pre-processing answer.
    pub(super) fn keep_processed_map(&mut self, preview: ItemStack, processed: ItemStack) {
        let recipe = self.crafting_recipe_result().cloned();
        self.state.prepared_craft = Some(Box::new(PreparedCraft {
            recipe,
            shown: Some(processed.clone()),
            processed_from: Some(preview),
        }));
        self.state.containers[RESULT][0] = Some(processed);
    }

    /// Keep the recipe output for revalidation and the actual slot for the take.
    /// The next grid change discards both together in `recompute`.
    pub fn set_prepared_craft(&mut self, mut result: Option<ItemStack>) {
        self.touch();
        tidy(&mut result);
        // Guest menus prepare again after every click, including inventory edits.
        if let Some(prepared) = &self.state.prepared_craft
            && prepared.processed_from.is_some()
            && prepared.processed_from == result
            && prepared.shown == self.state.containers[RESULT][0]
        {
            return;
        }
        let recipe = self.crafting_recipe_result();
        self.state.prepared_craft = (recipe != result.as_ref()).then(|| {
            Box::new(PreparedCraft {
                recipe: recipe.cloned(),
                shown: result.clone(),
                processed_from: None,
            })
        });
        self.state.containers[RESULT][0] = result;
    }

    /// A kept mod grid may have been placed from the book with a recipe
    /// hint. A fresh lookup without that hint can produce a different stack.
    pub fn restore_prepared_craft(
        &mut self,
        recipe: Option<String>,
        recipe_result: Option<ItemStack>,
        shown: Option<ItemStack>,
    ) {
        self.restore_recipe_used(recipe);
        self.state.prepared_craft = None;
        self.state.containers[RESULT][0] = recipe_result;
        self.set_prepared_craft(shown);
    }

    pub(super) fn prepared_result_slot(&self, slot: usize) -> bool {
        match self.state.slots[slot].role {
            Role::CraftResult => {
                self.state.prepare_result_hook
                    || self
                        .state
                        .prepared_craft
                        .as_ref()
                        .is_some_and(|p| p.processed_from.is_none() || p.processed_from != p.recipe)
            }
            Role::CombineResult => {
                self.state.kind == Kind::Smithing && self.state.prepare_result_hook
            }
            _ => false,
        }
    }

    pub(super) fn crafting_result_is_current(&self, env: &Env, slot: usize) -> bool {
        if !env.recipes.has_mod_crafting() {
            return true;
        }
        self.slot(slot).is_some()
            && self.result_recipe(env).is_some_and(|(_, result)| {
                self.crafting_recipe_result().is_some_and(|original| {
                    original.count == result.count && original.same_item_same_components(&result)
                })
            })
    }

    /// Drain the result takes once the click has settled. Snapshot every remaining
    /// stack before dispatch: a listener may refill one of these slots.
    pub fn take_mod_result_notices(&mut self) -> Vec<(i32, ItemStack, Option<ItemStack>)> {
        if self.state.mod_result_takes.is_empty() {
            return Vec::new();
        }
        self.touch();
        std::mem::take(&mut self.state.mod_result_takes)
            .into_iter()
            .map(|(slot, taken)| (slot as i32, taken, self.slot(slot).cloned()))
            .collect()
    }

    /// `ResultSlot.onTake` and the other `Slot.onTake` overrides.
    pub(super) fn on_take(&mut self, env: &Env, s: usize, taken: &mut ItemStack) {
        self.on_take_inner(env, s, taken, false);
    }

    pub(super) fn on_take_inner(
        &mut self,
        env: &Env,
        s: usize,
        taken: &mut ItemStack,
        repeated: bool,
    ) {
        self.touch();
        if self.state.slots[s].role == Role::ModResult {
            if env.loop_context.side() != LoopSide::Server || taken.count == 0 {
                return;
            }
            // Quick move already processed the destination copy. Other takes
            // must finish it before menu_slot_take snapshots what was handed out.
            Self::map_crafted(env.maps, taken);
            self.crafted_by(taken, taken.count as i32);
            if self.state.mod_result_hook {
                // A listener can split one preview into distinct derived maps.
                if let Some((_, total)) = self
                    .state
                    .mod_result_takes
                    .iter_mut()
                    .find(|(slot, total)| *slot == s && total.same_item_same_components(taken))
                {
                    total.count += taken.count;
                } else {
                    self.state.mod_result_takes.push((s, taken.clone()));
                }
            }
            return;
        }
        if self.state.slots[s].role == Role::Output {
            self.furnace_take(env, taken);
            return;
        }
        if self.state.slots[s].role == Role::Potion {
            if self.state.brewed_potion_hook && env.loop_context.side() == LoopSide::Server {
                self.state.brewed_potion_takes.push(taken.clone());
            }
            // BrewingStandMenu.PotionSlot.onTake: a stack with potion contents.
            if matches!(
                &*taken.item,
                "minecraft:potion" | "minecraft:splash_potion" | "minecraft:lingering_potion"
            ) {
                self.state.brewed.push(taken.clone());
            }
            return;
        }
        if self.state.slots[s].role == Role::MerchantResult {
            self.merchant_check_take_achievements(taken);
            self.merchant_take(env);
            return;
        }
        if self.state.slots[s].role == Role::StoneResult {
            // StonecutterMenu's result onTake: onCraftedBy, awardUsedRecipes,
            // one input used up, the result again for the selected recipe.
            self.crafted_by(taken, taken.count as i32);
            if let Some(r) = self
                .state
                .stone
                .used
                .and_then(|i| self.state.stone.recipes.get(i))
            {
                self.state
                    .crafted
                    .push((r.id.clone(), vec![self.state.containers[MAIN][0].clone()]));
            }
            if self.remove(env, 0, 1).is_some() {
                self.stone_setup_result(env, self.state.data[0]);
            }
            self.take_sound("minecraft:ui.stonecutter.take_result");
            return;
        }
        if self.state.slots[s].role == Role::GrindResult {
            if self.state.grind_hook {
                self.state.grind_take = Some(GrindstoneTake {
                    top: self.state.containers[MAIN][0].clone(),
                    bottom: self.state.containers[MAIN][1].clone(),
                    xp: self.state.grind_xp,
                    new_top: None,
                    new_bottom: None,
                });
                return;
            }
            // GrindstoneMenu's result onTake: the experience (from the inputs
            // before they go), then both inputs cleared.
            self.state.ground = Some(crate::stations::grindstone_xp_base(
                env.enchantments,
                self.state.containers[MAIN][0].as_ref(),
                self.state.containers[MAIN][1].as_ref(),
            ));
            self.put(env, 0, None);
            self.put(env, 1, None);
            return;
        }
        if self.state.slots[s].role == Role::CombineResult && self.state.kind == Kind::Anvil {
            if self.state.anvil_hook {
                self.state.anvil_craft = Some(AnvilCraft {
                    left: self.state.containers[MAIN][0].clone(),
                    right: self.state.containers[MAIN][1].clone(),
                    output: taken.clone(),
                    xp_cost: self.state.data[0],
                });
                return;
            }
            self.anvil_take(env);
            return;
        }
        if self.state.slots[s].role == Role::CombineResult {
            // SmithingMenu.onTake: onCraftedBy, the `ItemSmithedEvent` hook,
            // then awardUsedRecipes, then one of each input.
            if self.state.kind == Kind::Smithing {
                self.crafted_by(taken, taken.count as i32);
                // The client received a result stack, not a recipe to award.
                if env.loop_context.side() == LoopSide::Server {
                    let inputs = [0, 1, 2].map(|i| self.state.containers[MAIN][i].clone());
                    if self.state.item_smithed_hook && taken.count > 0 {
                        self.state
                            .item_smithed
                            .push((inputs.clone(), taken.clone()));
                    }
                    if let Some((id, _)) = env.station_recipes.smithing_recipe(
                        env.loop_context,
                        env.enchantments,
                        inputs[0].as_ref(),
                        inputs[1].as_ref(),
                        inputs[2].as_ref(),
                    ) {
                        self.state.crafted.push((id.to_owned(), inputs.into()));
                    }
                }
            }
            for i in 0..3 {
                if let Some(mut stack) = self.state.containers[MAIN][i].clone() {
                    stack.count -= 1;
                    self.put(env, i, Some(stack));
                }
            }
            self.state.combined = true;
            return;
        }
        if self.state.slots[s].role == Role::CartoResult {
            // CartographyTableMenu's result onTake: one of each input, the
            // take sound, then Slot.onTake's setChanged. The taken stack's
            // onCraftedBy is the caller's (map_crafted).
            self.remove(env, 0, 1);
            self.remove(env, 1, 1);
            self.take_sound("minecraft:ui.cartography_table.take_result");
            self.slot_changed(env, s);
            return;
        }
        if self.state.slots[s].role == Role::LoomResult {
            // LoomMenu's result onTake: one banner and one dye are used up.
            self.remove(env, 0, 1);
            self.remove(env, 1, 1);
            if self.state.containers[MAIN][0].is_none() || self.state.containers[MAIN][1].is_none()
            {
                self.state.data[0] = -1;
            }
            self.take_sound("minecraft:ui.loom.take_result");
            return;
        }
        if matches!(self.state.kind, Kind::CrafterBlock) && self.state.slots[s].container == MAIN {
            // Slot.onTake -> CrafterSlot.setChanged -> the result refresh.
            self.slot_changed(env, s);
            return;
        }
        if self.state.slots[s].role != Role::CraftResult {
            return;
        }
        // ResultSlot.checkTakeAchievements -> Item.onCraftedBy mutates the
        // actual taken stack, before the inputs are consumed.
        self.take_crafted_count(taken);
        if taken.count > 0 {
            Self::map_crafted(env.maps, taken);
        }
        let n = self.state.grid_size;
        let grid = self.state.containers[GRID].clone();
        let crafter = crate::crafting::Crafter::player(env.player);
        let map_scale = |id| {
            env.maps
                .and_then(|maps| maps.state(id))
                .map(|(_, scale)| scale)
        };
        // RecipeCraftingHolder.awardUsedRecipes: the recipe that made the
        // result (`recipeUsed`, the placed one after a recipe-book placement).
        if let Some((id, _)) = self.result_recipe(env) {
            let id = crate::crafting::qualified(id);
            let made = (id.clone(), taken.clone(), grid.clone());
            self.state.crafted.push((id, grid.clone()));
            self.state.item_crafted.push(made);
        }
        // ResultSlot.getRemainingItems asks again with no hint: the first match.
        // Only a repeat in this click follows our own unhinted recompute on
        // this exact grid. The first take can follow a recipe-book placement.
        // Mods and map scaling can consult live state between the two calls.
        let first = if repeated
            && matches!(self.state.kind, Kind::Inventory | Kind::Crafting)
            && self.state.recipe_hint.is_none()
            && !env.recipes.has_mod_crafting()
            && !crate::native_client_hooks::crafting_match_can_change()
            && !grid
                .iter()
                .flatten()
                .any(|s| s.data().is_some_and(|d| d.map_id.is_some()))
        {
            self.state.recipe_used.as_deref()
        } else {
            None
        };
        let first = first.or_else(|| {
            env.recipes
                .find_for(env.loop_context, crafter, &grid, n, &map_scale)
                .map(|(id, _)| id)
        });
        let remaining = match first {
            Some(id)
                if env.loop_context.side()
                    == horizon_world::native_load_context::LoopSide::Server
                    || !matches!(
                        env.recipes.recipe(id),
                        Some(crate::crafting::Recipe::Mod(_))
                    ) =>
            {
                env.recipes
                    .remainders(env.loop_context, id, &grid, n, &|s| env.remainder(s))
            }
            Some(_) => grid
                .iter()
                .map(|cell| cell.as_ref().and_then(|s| env.remainder(s)))
                .collect(),
            // No recipe matches: the result is a mod's (`prepare_item_craft`,
            // or a patched `recompute`). Its take still uses one of each
            // occupied slot, with each item's own remainder, as Paper's
            // `PrepareItemCraftEvent` keeps vanilla's take.
            None => grid
                .iter()
                .map(|cell| cell.as_ref().and_then(|s| env.remainder(s)))
                .collect(),
        };
        for cell in 0..n * n {
            let mut here = self.state.containers[GRID][cell].take();
            if let Some(stack) = here.as_mut() {
                stack.count -= 1;
            }
            tidy(&mut here);
            self.state.containers[GRID][cell] = here;
            if let Some(replacement) = remaining.get(cell).cloned().flatten() {
                match self.state.containers[GRID][cell].as_mut() {
                    None => self.state.containers[GRID][cell] = Some(replacement),
                    Some(have) if have.same_item_same_components(&replacement) => {
                        let mut merged = replacement;
                        merged.count += have.count;
                        self.state.containers[GRID][cell] = Some(merged);
                    }
                    Some(_) => {
                        let mut left = replacement;
                        if !self.inventory_add(env, &mut left) {
                            self.drop_stack(&left);
                        }
                    }
                }
            }
        }
        self.recompute(env);
    }
}
