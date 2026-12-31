use super::*;

pub(super) fn equip(env: &Env, stack: &ItemStack) -> Equip {
    match crate::mobs::equip::equippable(env.items, stack).map(|e| e.slot) {
        Some("feet") => Equip::Armor(0),
        Some("legs") => Equip::Armor(1),
        Some("chest") => Equip::Armor(2),
        Some("head") => Equip::Armor(3),
        Some("offhand") => Equip::Offhand,
        _ => Equip::Other,
    }
}

pub(super) fn move_to(
    menu: &mut Menu,
    env: &Env,
    stack: &mut ItemStack,
    start: usize,
    end: usize,
    backwards: bool,
) -> bool {
    menu.touch();
    menu.move_to_equip_source(env, stack, start, end, backwards)
}

/// Stage pending handouts until accepted, except at the two vanilla tables
/// that process the result in place before attempting the transfer.
pub(super) fn quick_move(
    menu: &mut Menu,
    env: &Env,
    index: usize,
    repeated: bool,
) -> Option<ItemStack> {
    menu.touch();
    let stack = menu.slot(index)?.clone();
    if !matches!(menu.state.kind, Kind::Crafting | Kind::Cartography)
        && menu.pending_map_result(index, &stack)
        && let Some(maps) = env.maps
    {
        let mut moved = None;
        maps.with_staged(&mut |maps| {
            let mut result = stack.clone();
            Menu::map_crafted(Some(maps), &mut result);
            moved = menu.quick_move_stack(
                &Env {
                    maps: Some(maps),
                    ..*env
                },
                index,
                result,
            );
            moved.is_some()
        });
        return moved;
    }
    if repeated {
        quick_move_stack(menu, env, index, stack, true)
    } else {
        menu.quick_move_stack(env, index, stack)
    }
}

pub(super) fn quick_move_stack(
    menu: &mut Menu,
    env: &Env,
    index: usize,
    mut stack: ItemStack,
    repeated: bool,
) -> Option<ItemStack> {
    let mut clicked = stack.clone();
    let total = menu.state.slots.len();
    let mut check_count = true;
    let mut after_take = false;
    match menu.state.kind {
        Kind::ItemPicker => {
            // ItemPickerMenu.quickMoveStack: a hotbar stack is deleted.
            if index >= total - 9 {
                menu.put(env, index, None);
            }
            return None;
        }
        Kind::Chest(rows) => {
            check_count = false;
            let n = rows * 9;
            if index < n {
                if !menu.move_to(env, &mut stack, n, total, true) {
                    return None;
                }
            } else if !menu.move_to(env, &mut stack, 0, n, false) {
                return None;
            }
        }
        Kind::Hopper => {
            check_count = false;
            if index < 5 {
                if !menu.move_to(env, &mut stack, 5, 41, true) {
                    return None;
                }
            } else if !menu.move_to(env, &mut stack, 0, 5, false) {
                return None;
            }
        }
        // A crafting grid's result: CraftingMenu.quickMoveStack's (always to
        // the 36 inventory slots, never into equipment slots).
        Kind::Mod(t) if menu.state.slots[index].role == Role::CraftResult => {
            after_take = true;
            if !menu.move_to(env, &mut stack, t.slots, t.slots + 36, true) {
                return None;
            }
        }
        // ChestMenu.quickMoveStack over the mod's slots; when the menu
        // declares `player_equipment`, an inventory shift-click that the
        // container refuses falls through to `InventoryMenu`'s armour and
        // off-hand equip rule, and a shift-click from an equipment slot
        // returns to the inventory.
        Kind::Mod(t) => {
            check_count = false;
            let n = t.slots;
            let inv_end = n + 36;
            after_take = menu.state.slots[index].role == Role::ModResult;
            if index < n {
                if !menu.move_to(env, &mut stack, n, inv_end, true) {
                    return None;
                }
            } else if index >= inv_end {
                if !menu.move_to(env, &mut stack, n, inv_end, false) {
                    return None;
                }
            } else if !menu.move_to(env, &mut stack, 0, n, false) {
                if !t.player_equipment {
                    return None;
                }
                match Menu::equip(env, &clicked) {
                    Equip::Armor(eq) => {
                        let pos = inv_end + (3 - eq);
                        if menu.has_item(pos) || !menu.move_to(env, &mut stack, pos, pos + 1, false)
                        {
                            return None;
                        }
                    }
                    Equip::Offhand => {
                        let pos = inv_end + 4;
                        if menu.has_item(pos) || !menu.move_to(env, &mut stack, pos, pos + 1, false)
                        {
                            return None;
                        }
                    }
                    Equip::Other => return None,
                }
            }
        }
        Kind::Shulker => {
            check_count = false;
            if index < 27 {
                if !menu.move_to(env, &mut stack, 27, total, true) {
                    return None;
                }
            } else if !menu.move_to(env, &mut stack, 0, 27, false) {
                return None;
            }
        }
        Kind::Dispenser | Kind::Crafter | Kind::CrafterBlock => {
            after_take = true;
            if index < 9 {
                if !menu.move_to(env, &mut stack, 9, 45, true) {
                    return None;
                }
            } else if !menu.move_to(env, &mut stack, 0, 9, false) {
                return None;
            }
        }
        Kind::Brewing => {
            after_take = true;
            let slot = menu.state.slots[index];
            let commit = |m: &mut Menu, stack: &ItemStack| {
                m.containers[slot.container][slot.index] = (stack.count > 0).then(|| stack.clone());
            };
            if index <= 4 {
                if !menu.move_to(env, &mut stack, 5, 41, true) {
                    return None;
                }
            } else if crate::brewing::brewing_fuel(env.items, &clicked).is_some() {
                let moved = menu.move_to(env, &mut stack, 4, 5, false);
                if moved
                    || (env.brewing.is_reagent(&stack)
                        && !menu.move_to(env, &mut stack, 3, 4, false))
                {
                    commit(menu, &stack);
                    return None;
                }
            } else if env.brewing.is_reagent(&stack) {
                if !menu.move_to(env, &mut stack, 3, 4, false) {
                    return None;
                }
            } else if env.brewing.is_bottle(&stack)
                || env
                    .items
                    .item_tags
                    .get("minecraft:brewing_potion_inputs")
                    .is_some_and(|m| m.contains(&*stack.item))
            {
                if !menu.move_to(env, &mut stack, 0, 3, false) {
                    return None;
                }
            } else if (5..32).contains(&index) {
                if !menu.move_to(env, &mut stack, 32, 41, false) {
                    return None;
                }
            } else if (32..41).contains(&index) {
                if !menu.move_to(env, &mut stack, 5, 32, false) {
                    return None;
                }
            } else if !menu.move_to(env, &mut stack, 5, 41, false) {
                return None;
            }
        }
        Kind::Loom => {
            after_take = true;
            if index == 3 {
                if !menu.move_to(env, &mut stack, 4, 40, true) {
                    return None;
                }
            } else if index > 3 {
                let target = if Menu::is_banner(&stack) {
                    Some(0)
                } else if env.banners.loom_dye(env.items, &stack).is_some() {
                    Some(1)
                } else if env.banners.is_pattern_item(env.items, &stack) {
                    Some(2)
                } else {
                    None
                };
                match target {
                    Some(t) => {
                        if !menu.move_to(env, &mut stack, t, t + 1, false) {
                            return None;
                        }
                    }
                    None if index < 31 => {
                        if !menu.move_to(env, &mut stack, 31, 40, false) {
                            return None;
                        }
                    }
                    None => {
                        if index < 40 && !menu.move_to(env, &mut stack, 4, 31, false) {
                            return None;
                        }
                    }
                }
            } else if !menu.move_to(env, &mut stack, 4, 40, false) {
                return None;
            }
        }
        Kind::Stonecutter => {
            after_take = true;
            if index == 1 {
                if !menu.move_to(env, &mut stack, 2, 38, true) {
                    return None;
                }
            } else if index == 0 {
                if !menu.move_to(env, &mut stack, 2, 38, false) {
                    return None;
                }
            } else if env
                .stonecutting()
                .iter()
                .any(|r| r.input.test_in(env.loop_context, &stack))
            {
                if !menu.move_to(env, &mut stack, 0, 1, false) {
                    return None;
                }
            } else if (2..29).contains(&index) {
                if !menu.move_to(env, &mut stack, 29, 38, false) {
                    return None;
                }
            } else if (29..38).contains(&index) && !menu.move_to(env, &mut stack, 2, 29, false) {
                return None;
            }
        }
        Kind::Grindstone => {
            after_take = true;
            let full = menu.state.containers[MAIN].iter().all(Option::is_some);
            if index == 2 {
                if !menu.move_to(env, &mut stack, 3, 39, true) {
                    return None;
                }
            } else if index == 0 || index == 1 {
                if !menu.move_to(env, &mut stack, 3, 39, false) {
                    return None;
                }
            } else if full {
                if (3..30).contains(&index) {
                    if !menu.move_to(env, &mut stack, 30, 39, false) {
                        return None;
                    }
                } else if (30..39).contains(&index) && !menu.move_to(env, &mut stack, 3, 30, false)
                {
                    return None;
                }
            } else if !menu.move_to(env, &mut stack, 0, 2, false) {
                return None;
            }
        }
        Kind::Cartography => {
            after_take = true;
            if index == 2 {
                if Menu::map_crafted(env.maps, &mut stack) {
                    // The live cartography result changes even if the move fails.
                    clicked = stack.clone();
                    menu.state.containers[RESULT][0] = Some(stack.clone());
                }
                if !menu.move_to(env, &mut stack, 3, 39, true) {
                    return None;
                }
            } else if index == 0 || index == 1 {
                if !menu.move_to(env, &mut stack, 3, 39, false) {
                    return None;
                }
            } else if stack.data().is_some_and(|d| d.map_id.is_some()) {
                if !menu.move_to(env, &mut stack, 0, 1, false) {
                    return None;
                }
            } else if Menu::is_carto_extra(&stack) {
                if !menu.move_to(env, &mut stack, 1, 2, false) {
                    return None;
                }
            } else if (3..30).contains(&index) {
                if !menu.move_to(env, &mut stack, 30, 39, false) {
                    return None;
                }
            } else if (30..39).contains(&index) && !menu.move_to(env, &mut stack, 3, 30, false) {
                return None;
            }
        }
        // LecternMenu.quickMoveStack moves nothing.
        Kind::Lectern => return None,
        Kind::Mount(columns) => {
            // AbstractMountInventoryMenu.quickMoveStack: no count check
            // and no onTake.
            check_count = false;
            let start = 2 + columns * 3;
            if index < start {
                if !menu.move_to(env, &mut stack, start, total, true) {
                    return None;
                }
            } else if menu.may_place(env, 1, &stack) && menu.state.containers[MAIN][1].is_none() {
                if !menu.move_to(env, &mut stack, 1, 2, false) {
                    return None;
                }
            } else if menu.may_place(env, 0, &stack) && menu.state.containers[MAIN][0].is_none() {
                if !menu.move_to(env, &mut stack, 0, 1, false) {
                    return None;
                }
            } else if columns == 0 || !menu.move_to(env, &mut stack, 2, start, false) {
                // Between the inventory and the hotbar: the stack shrinks
                // in its slot and EMPTY is returned either way.
                let (main_end, hotbar_end) = (start + 27, start + 36);
                if (main_end..hotbar_end).contains(&index) {
                    menu.move_to(env, &mut stack, start, main_end, false);
                } else if (start..main_end).contains(&index) {
                    menu.move_to(env, &mut stack, main_end, hotbar_end, false);
                }
                let slot = menu.state.slots[index];
                menu.state.containers[slot.container][slot.index] =
                    (stack.count > 0).then(|| stack.clone());
                return None;
            }
        }
        Kind::Beacon => {
            // BeaconMenu.quickMoveStack.
            after_take = true;
            if index == 0 {
                if !menu.move_to(env, &mut stack, 1, 37, true) {
                    return None;
                }
            } else if menu.state.containers[MAIN][0].is_none()
                && menu.may_place(env, 0, &stack)
                && stack.count == 1
            {
                if !menu.move_to(env, &mut stack, 0, 1, false) {
                    return None;
                }
            } else if (1..28).contains(&index) {
                if !menu.move_to(env, &mut stack, 28, 37, false) {
                    return None;
                }
            } else if (28..37).contains(&index) {
                if !menu.move_to(env, &mut stack, 1, 28, false) {
                    return None;
                }
            } else if !menu.move_to(env, &mut stack, 1, 37, false) {
                return None;
            }
        }
        Kind::Enchanting => {
            after_take = true;
            if index < 2 {
                if !menu.move_to(env, &mut stack, 2, 38, true) {
                    return None;
                }
            } else if &*stack.item == "minecraft:lapis_lazuli" {
                if !menu.move_to(env, &mut stack, 1, 2, true) {
                    return None;
                }
            } else {
                // One item into the empty item slot (setByPlayer).
                if menu.state.containers[MAIN][0].is_some() || !menu.may_place(env, 0, &stack) {
                    return None;
                }
                let single = ItemStack {
                    count: 1,
                    ..stack.clone()
                };
                stack.count -= 1;
                // The source slot keeps the rest while the item slot changes.
                let slot = menu.state.slots[index];
                menu.state.containers[slot.container][slot.index] =
                    (stack.count > 0).then(|| stack.clone());
                menu.set_by_player(env, 0, Some(single));
            }
        }
        Kind::Anvil | Kind::Smithing => {
            // ItemCombinerMenu.quickMoveStack.
            after_take = true;
            let result = if menu.state.kind == Kind::Anvil { 2 } else { 3 };
            let (start, use_row) = (result + 1, result + 28);
            let end = result + 37;
            let into_inputs = menu.state.kind == Kind::Anvil
                || (0..3).any(|i| {
                    menu.state.containers[MAIN][i].is_none()
                        && env
                            .station_recipes
                            .smithing_accepts(env.loop_context, i, &stack)
                });
            if index == result {
                if !menu.move_to(env, &mut stack, start, end, true) {
                    return None;
                }
            } else if index < result {
                if !menu.move_to(env, &mut stack, start, end, false) {
                    return None;
                }
            } else if into_inputs && (start..end).contains(&index) {
                if !menu.move_to(env, &mut stack, 0, result, false) {
                    return None;
                }
            } else if (start..use_row).contains(&index) {
                if !menu.move_to(env, &mut stack, use_row, end, false) {
                    return None;
                }
            } else if (use_row..end).contains(&index)
                && !menu.move_to(env, &mut stack, start, use_row, false)
            {
                return None;
            }
        }
        Kind::Merchant => {
            after_take = true;
            if index == 2 {
                if !menu.move_to(env, &mut stack, 3, 39, true) {
                    return None;
                }
                // Slot.onQuickCraft uses the original copy and the moved count.
                menu.add_remove_count(clicked.count - stack.count);
                menu.merchant_check_take_achievements(&clicked);
                // MerchantMenu.playTradeSound: not for a client's merchant.
                if let Some(m) = menu.state.merchant.as_mut().filter(|m| !m.client_side) {
                    m.events.push(crate::merchant::Event::TradeSound);
                }
            } else if index != 0 && index != 1 {
                if (3..30).contains(&index) {
                    if !menu.move_to(env, &mut stack, 30, 39, false) {
                        return None;
                    }
                } else if (30..39).contains(&index) && !menu.move_to(env, &mut stack, 3, 30, false)
                {
                    return None;
                }
            } else if !menu.move_to(env, &mut stack, 3, 39, false) {
                return None;
            }
        }
        Kind::Furnace(recipe) => {
            after_take = true;
            if index == 2 {
                if !menu.move_to(env, &mut stack, 3, 39, true) {
                    return None;
                }
                // Slot.onQuickCraft -> FurnaceResultSlot.onQuickCraft:
                // the moved count, with the stack as it was.
                let moved = clicked.count - stack.count;
                if moved > 0 {
                    menu.state.output_removed += moved;
                    menu.furnace_take(env, &clicked);
                }
            } else if index != 1 && index != 0 {
                let smelts = env.recipes.cooking_accepts(
                    env.loop_context,
                    &format!("minecraft:{recipe}"),
                    &stack,
                );
                if smelts {
                    if !menu.move_to(env, &mut stack, 0, 1, false) {
                        return None;
                    }
                } else if Menu::is_fuel(env, &stack) {
                    if !menu.move_to(env, &mut stack, 1, 2, false) {
                        return None;
                    }
                } else if (3..30).contains(&index) {
                    if !menu.move_to(env, &mut stack, 30, 39, false) {
                        return None;
                    }
                } else if (30..39).contains(&index) && !menu.move_to(env, &mut stack, 3, 30, false)
                {
                    return None;
                }
            } else if !menu.move_to(env, &mut stack, 3, 39, false) {
                return None;
            }
        }
        Kind::Crafting => {
            after_take = true;
            if index == 0 {
                let processed = Menu::map_crafted(env.maps, &mut stack);
                if !menu.move_to(env, &mut stack, 10, 46, true) {
                    if processed {
                        menu.keep_processed_map(clicked, stack);
                    }
                    return None;
                }
                if processed {
                    // ResultSlot.onQuickCraft processes the original copy too. Its
                    // saved map is separate from the stack delivered to the player.
                    Menu::map_crafted(env.maps, &mut clicked);
                    clicked = ItemStack {
                        count: clicked.count,
                        ..stack.clone()
                    };
                }
            } else if (10..46).contains(&index) {
                if !menu.move_to(env, &mut stack, 1, 10, false) {
                    if index < 37 {
                        if !menu.move_to(env, &mut stack, 37, 46, false) {
                            return None;
                        }
                    } else if !menu.move_to(env, &mut stack, 10, 37, false) {
                        return None;
                    }
                }
            } else if !menu.move_to(env, &mut stack, 10, 46, false) {
                return None;
            }
        }
        Kind::Inventory => {
            after_take = true;
            let equip = Menu::equip(env, &clicked);
            let armor_free = |m: &Menu, eq: usize| !m.has_item(8 - eq);
            if index == 0 {
                if !menu.move_to(env, &mut stack, 9, 45, true) {
                    return None;
                }
            } else if (1..9).contains(&index) {
                if !menu.move_to(env, &mut stack, 9, 45, false) {
                    return None;
                }
            } else if matches!(equip, Equip::Armor(eq) if armor_free(menu, eq)) {
                let Equip::Armor(eq) = equip else {
                    unreachable!()
                };
                let pos = 8 - eq;
                if !menu.move_to(env, &mut stack, pos, pos + 1, false) {
                    return None;
                }
            } else if matches!(equip, Equip::Offhand) && !menu.has_item(45) {
                if !menu.move_to(env, &mut stack, 45, 46, false) {
                    return None;
                }
            } else if (9..36).contains(&index) {
                if !menu.move_to(env, &mut stack, 36, 45, false) {
                    return None;
                }
            } else if (36..45).contains(&index) {
                if !menu.move_to(env, &mut stack, 9, 36, false) {
                    return None;
                }
            } else if !menu.move_to(env, &mut stack, 9, 45, false) {
                return None;
            }
        }
    }
    // The stack was edited in place in its slot.
    let slot = menu.state.slots[index];
    if stack.count == 0 {
        menu.state.containers[slot.container][slot.index] = None;
        // InventoryMenu: setByPlayer(EMPTY, clicked).
        menu.set_by_player_from(env, index, None, Some(&clicked));
    } else {
        if slot.role == Role::ModResult {
            // Untaken units remain a preview, with their original directive.
            menu.state.containers[slot.container][slot.index]
                .as_mut()?
                .count = stack.count;
        } else {
            menu.state.containers[slot.container][slot.index] = Some(stack.clone());
        }
        menu.slot_changed(env, index);
    }
    if check_count && stack.count == clicked.count {
        return None;
    }
    if after_take || matches!(menu.state.kind, Kind::Inventory | Kind::Crafting) {
        // A merchant, stonecutter or smithing result reports what its move left behind, a
        // crafting result the copy it takes (which Item.onCraftedBy may still change).
        menu.take_after_quick_move(env, index, &mut clicked, &mut stack, repeated);
    }
    // What the result slot's move left over is dropped.
    if (index == 0 && matches!(menu.state.kind, Kind::Inventory | Kind::Crafting))
        || (index == 1 && menu.state.kind == Kind::Stonecutter)
        || (menu.state.kind == Kind::Smithing
            && menu.state.slots[index].role == Role::CombineResult)
        || (matches!(menu.state.kind, Kind::Mod(_))
            && menu.state.slots[index].role == Role::CraftResult)
    {
        menu.drop_stack(&stack);
    }
    Some(clicked)
}
