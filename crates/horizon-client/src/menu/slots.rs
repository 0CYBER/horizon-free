use super::*;

pub(super) fn mod_crafting(menu: &Menu) -> Option<crate::containers::ModCrafting> {
    match menu.state.kind {
        Kind::Mod(t) => t.crafting,
        _ => None,
    }
}

pub(super) fn load_container(menu: &mut Menu, env: &Env, items: &[Option<ItemStack>]) {
    menu.touch();
    let result = menu.mod_crafting().map(|c| c.result);
    for (k, stack) in items.iter().enumerate().take(menu.container_slot_count()) {
        if Some(k) != result {
            menu.put(env, k, stack.clone());
        }
    }
    menu.recompute(env);
}

pub(super) fn may_place(menu: &Menu, env: &Env, s: usize, stack: &ItemStack) -> bool {
    if menu.state.slots[s].role == Role::Hidden {
        return false;
    }
    let own = menu.vanilla_may_place(env, s, stack);
    menu.slot_rules(env, s, stack, own, menu.vanilla_slot_max(s, stack))
        .0
}

pub(super) fn vanilla_may_place(menu: &Menu, env: &Env, s: usize, stack: &ItemStack) -> bool {
    match menu.state.slots[s].role {
        Role::Plain | Role::CreativeDisplay => true,
        Role::Armor(eq) => Menu::armor_may_place(env, eq, stack),
        Role::MountEquip(slot) => menu.mount_may_place(env, slot, stack),
        Role::Shulker => fits_inside_container_items(env.loop_context, env.items, stack),
        Role::Mod | Role::ModResult => menu.state.slots[s].role == Role::Mod,
        Role::Hidden => false,
        Role::Fuel => Menu::is_fuel(env, stack) || Menu::is_bucket(stack),
        Role::Output | Role::CraftResult | Role::Inert => false,
        Role::CrafterIn => menu.state.data.get(menu.state.slots[s].index) != Some(&1),
        Role::Potion => {
            env.brewing.is_bottle(stack)
                || env
                    .items
                    .item_tags
                    .get("minecraft:brewing_potion_inputs")
                    .is_some_and(|m| m.contains(&*stack.item))
        }
        Role::Ingredient => env.brewing.is_reagent(stack),
        Role::BrewFuel => crate::brewing::brewing_fuel(env.items, stack).is_some(),
        Role::LoomBanner => Menu::is_banner(stack),
        Role::LoomDye => env.banners.loom_dye(env.items, stack).is_some(),
        Role::LoomPattern => env.banners.is_pattern_item(env.items, stack),
        Role::GrindInput => crate::stations::grindstone_accepts(env.loop_context, env.items, stack),
        Role::SmithInput(i) => env
            .station_recipes
            .smithing_accepts(env.loop_context, i, stack),
        Role::EnchantItem => true,
        Role::Lapis => &*stack.item == "minecraft:lapis_lazuli",
        Role::BeaconPay => env
            .items
            .item_tags
            .get("minecraft:beacon_payment_items")
            .is_some_and(|t| t.contains(&*stack.item)),
        Role::CartoMap => stack.data().is_some_and(|d| d.map_id.is_some()),
        Role::CartoExtra => Menu::is_carto_extra(stack),
        Role::LoomResult
        | Role::MerchantResult
        | Role::StoneResult
        | Role::GrindResult
        | Role::CombineResult
        | Role::CartoResult => false,
    }
}

pub(super) fn may_pickup(menu: &Menu, env: &Env, s: usize) -> bool {
    menu.vanilla_may_pickup(env, s) && menu.parts_may_pickup(env, s)
}

pub(super) fn parts_may_pickup(menu: &Menu, env: &Env, s: usize) -> bool {
    let id = menu
        .registry_id()
        .or((menu.state.kind == Kind::Inventory).then_some(PLAYER_INVENTORY_MENU));
    let (Some(id), Some(stack)) = (id, menu.slot(s)) else {
        return true;
    };
    let index = menu.state.slots[s].index;
    apply_menu_slot_pickup(env.slot_rules, id, index, stack, menu.slot_context(env, s))
}

pub(super) fn vanilla_may_pickup(menu: &Menu, env: &Env, s: usize) -> bool {
    match menu.state.slots[s].role {
        Role::Inert | Role::Hidden => false,
        Role::CraftResult => menu.crafting_result_is_current(env, s),
        // AnvilMenu.mayPickup: the levels to pay, and a price.
        Role::CombineResult if menu.state.kind == Kind::Anvil => {
            (menu.state.creative || menu.state.levels >= menu.state.data[0])
                && menu.state.data[0] > 0
        }
        Role::MerchantResult => menu
            .merchant
            .as_ref()
            .and_then(|m| m.offers.get(m.active?))
            .is_some_and(|o| {
                let (a, b) = (
                    menu.state.containers[MAIN][0].as_ref(),
                    menu.state.containers[MAIN][1].as_ref(),
                );
                o.satisfied_by(env.items, a, b) || o.satisfied_by(env.items, b, a)
            }),
        Role::Armor(_) | Role::MountEquip(_) => match menu.slot(s) {
            Some(stack) => menu.state.creative || !env.enchantments.prevents_armor_change(stack),
            None => true,
        },
        _ => true,
    }
}

pub(super) fn slot_holds(menu: &Menu, env: &Env, s: usize, stack: &ItemStack) -> u32 {
    if menu.state.slots[s].role == Role::Hidden {
        return 0;
    }
    let (allowed, max) = menu.slot_rules(
        env,
        s,
        stack,
        menu.vanilla_may_place(env, s, stack),
        menu.vanilla_slot_max(s, stack),
    );
    if allowed {
        menu.limit_slot_max(s, max)
    } else {
        0
    }
}

pub(super) fn takes_one(menu: &Menu, env: &Env, s: usize, stack: &ItemStack) -> bool {
    menu.may_place(env, s, stack)
        && menu.slot(s).is_none_or(|have| {
            have.same_item_same_components(stack) && have.count < menu.slot_max(env, s, have)
        })
}

pub(super) fn quick_move_landing(menu: &mut Menu, env: &Env, index: usize) -> Vec<usize> {
    menu.touch();
    let Some(mut stack) = menu.slot(index).cloned() else {
        return Vec::new();
    };
    if !menu.may_pickup(env, index) {
        return Vec::new();
    }
    let map_result = menu.pending_map_result(index, &stack);
    if !menu.is_result(index) && !map_result {
        stack.count = 1;
        let slot = menu.state.slots[index];
        menu.state.containers[slot.container][slot.index] = Some(stack.clone());
    }
    let before: Vec<Option<ItemStack>> = (0..menu.state.slots.len())
        .map(|i| menu.slot(i).cloned())
        .collect();
    if map_result && let Some(maps) = env.maps {
        // The caller discards the simulated menu. Match the destination against
        // the processed copy, but discard its level effects with the simulation.
        let mut landing = None;
        maps.with_staged(&mut |maps| {
            landing = menu.quick_move(
                &Env {
                    maps: Some(maps),
                    ..*env
                },
                index,
            );
            false
        });
        let Some(processed) = landing else {
            return Vec::new();
        };
        stack = processed;
    } else {
        menu.quick_move(env, index);
    }
    let (mut partial, mut empty) = (Vec::new(), Vec::new());
    let mut moved = 0;
    for i in (0..menu.state.slots.len()).filter(|&i| i != index && !menu.is_result(i)) {
        let had = before[i].as_ref().map_or(0, |b| b.count);
        let got = menu
            .slot(i)
            .filter(|now| now.same_item_same_components(&stack))
            .map_or(0, |now| now.count.saturating_sub(had));
        if got > 0 {
            moved += got;
            if had > 0 {
                partial.push(i);
            } else {
                empty.push(i);
            }
        }
    }
    if moved < stack.count {
        return Vec::new();
    }
    partial.extend(empty);
    partial
}

pub(super) fn slot_rules(
    menu: &Menu,
    env: &Env,
    s: usize,
    stack: &ItemStack,
    own: bool,
    max: u32,
) -> (bool, u32) {
    let Some(id) = menu.registry_id() else {
        return (own, max.min(Menu::max_stack(env, stack)));
    };
    apply_menu_slot_rules(
        env.slot_rules,
        id,
        menu.state.slots[s].index,
        stack,
        menu.slot_context(env, s),
        own,
        max,
        Menu::max_stack(env, stack),
    )
}

pub(super) fn slot_max(menu: &Menu, env: &Env, s: usize, stack: &ItemStack) -> u32 {
    let max = menu
        .slot_rules(
            env,
            s,
            stack,
            menu.vanilla_may_place(env, s, stack),
            menu.vanilla_slot_max(s, stack),
        )
        .1;
    menu.limit_slot_max(s, max)
}

pub(super) fn vanilla_slot_max(menu: &Menu, s: usize, stack: &ItemStack) -> u32 {
    match menu.state.slots[s].role {
        Role::Armor(_)
        | Role::MountEquip(_)
        | Role::Potion
        | Role::EnchantItem
        | Role::BeaconPay => 1,
        // The lectern's bookAccess holds one.
        Role::Plain
            if menu.state.kind == Kind::Lectern && menu.state.slots[s].container == MAIN =>
        {
            1
        }
        Role::Fuel if Menu::is_bucket(stack) => 1,
        Role::Mod | Role::ModResult => CONTAINER_MAX,
        // `Container.getMaxStackSize` is vanilla's 99, which no data pack's
        // item reaches; a native mod's item may, and its own size is the cap.
        _ => u32::MAX,
    }
}

pub(super) fn put(menu: &mut Menu, env: &Env, s: usize, mut stack: Option<ItemStack>) {
    menu.touch();
    tidy(&mut stack);
    let slot = menu.state.slots[s];
    // LecternBlockEntity's bookAccess.setItem does nothing.
    if menu.state.kind == Kind::Lectern && slot.container == MAIN {
        return;
    }
    // SimpleContainer / BaseContainerBlockEntity.setItem: limitSize to
    // getMaxStackSize(stack). The loom's result is a SimpleContainer too.
    if (slot.container == MAIN || slot.role == Role::LoomResult)
        && let Some(st) = stack.as_mut()
    {
        st.count = st.count.min(Menu::max_stack(env, st));
        // The beacon's container holds one item (getMaxStackSize 1).
        if menu.state.kind == Kind::Beacon {
            st.count = st.count.min(1);
        }
    }
    // CrafterBlockEntity.setItem: filling a disabled (empty) slot enables it.
    if menu.state.kind == Kind::CrafterBlock
        && slot.container == MAIN
        && menu.state.data[slot.index] == 1
        && menu.state.containers[MAIN][slot.index].is_none()
    {
        menu.state.data[slot.index] = 0;
    }
    menu.state.containers[slot.container][slot.index] = stack;
    if slot.container == GRID {
        menu.recompute(env);
    }
    menu.slot_changed(env, s);
}

pub(super) fn set_by_player(menu: &mut Menu, env: &Env, s: usize, stack: Option<ItemStack>) {
    menu.touch();
    let previous = menu.slot(s).cloned();
    menu.set_by_player_from(env, s, stack, previous.as_ref());
}

pub(super) fn set_by_player_from(
    menu: &mut Menu,
    env: &Env,
    s: usize,
    mut stack: Option<ItemStack>,
    previous: Option<&ItemStack>,
) {
    menu.touch();
    tidy(&mut stack);
    if let Some(slot) = menu.equipment_slot(s) {
        let same = match (previous.filter(|p| p.count > 0), stack.as_ref()) {
            (None, None) => true,
            (Some(a), Some(b)) => a.same_item_same_components(b),
            _ => false,
        };
        if !same {
            menu.state.equipped.push((slot, stack.clone()));
        }
    }
    menu.put(env, s, stack);
}

pub(super) fn equipment_slot(menu: &Menu, s: usize) -> Option<&'static str> {
    let slot = menu.state.slots[s];
    match slot.role {
        Role::Armor(eq) => Some(equippable::ARMOR_SLOTS[eq]),
        _ if slot.container == PLAYER && slot.index == OFFHAND => Some("offhand"),
        _ => None,
    }
}

pub(super) fn remove(menu: &mut Menu, env: &Env, s: usize, amount: u32) -> Option<ItemStack> {
    menu.touch();
    let slot = menu.state.slots[s];
    if matches!(slot.role, Role::MerchantResult | Role::CraftResult) {
        let count = amount.min(menu.slot(s).map_or(0, |stack| stack.count));
        menu.state.remove_count = menu.state.remove_count.wrapping_add(count as i32);
    }
    // ResultContainer.removeItem takes the whole stack; the loom's result
    // is a SimpleContainer slot and splits.
    if slot.container == RESULT && slot.role != Role::LoomResult {
        return menu.state.containers[RESULT][0].take();
    }
    let cell = &mut menu.state.containers[slot.container][slot.index];
    let out = cell
        .as_mut()
        .filter(|c| c.count > 0)
        .map(|c| split(c, amount));
    tidy(cell);
    // FurnaceResultSlot.remove counts what it gave.
    if slot.role == Role::Output {
        menu.state.output_removed += out.as_ref().map_or(0, |o| o.count);
    }
    // LecternBlockEntity: an emptied book slot is onBookItemRemove (page 0).
    if menu.state.kind == Kind::Lectern && slot.container == MAIN && cell.is_none() {
        menu.state.data[0] = 0;
    }
    if out.is_some() && slot.container == GRID {
        menu.recompute(env);
    }
    // SimpleContainer.removeItem calls setChanged when it took something;
    // MerchantContainer.removeItem updates the result after a payment slot.
    if out.is_some()
        && matches!(
            menu.state.kind,
            Kind::Loom
                | Kind::Merchant
                | Kind::Stonecutter
                | Kind::Grindstone
                | Kind::Anvil
                | Kind::Smithing
                | Kind::Enchanting
                | Kind::Cartography
        )
    {
        menu.slot_changed(env, s);
    }
    out
}

pub(super) fn try_remove(
    menu: &mut Menu,
    env: &Env,
    s: usize,
    amount: u32,
    max_amount: u32,
) -> Option<ItemStack> {
    menu.touch();
    if !menu.may_pickup(env, s) {
        return None;
    }
    if !menu.allow_modification(env, s) && max_amount < menu.slot(s).map_or(0, |c| c.count) {
        return None;
    }
    let result = menu.remove(env, s, amount.min(max_amount))?;
    if menu.slot(s).is_none() {
        menu.set_by_player_from(env, s, None, Some(&result));
    }
    Some(result)
}

pub(super) fn safe_take(
    menu: &mut Menu,
    env: &Env,
    s: usize,
    amount: u32,
    max_amount: u32,
) -> Option<ItemStack> {
    menu.touch();
    let mut result = menu.try_remove(env, s, amount, max_amount)?;
    menu.on_take(env, s, &mut result);
    if menu.state.slots[s].role == Role::CartoResult {
        Menu::map_crafted(env.maps, &mut result);
    }
    Some(result)
}

pub(super) fn slot_with_space(menu: &Menu, env: &Env, stack: &ItemStack) -> Option<usize> {
    super::slot_with_space(
        &menu.state.containers[PLAYER],
        menu.state.selected,
        Some(env.loop_context),
        env.items,
        stack,
    )
}

pub(super) fn inventory_add(menu: &mut Menu, env: &Env, stack: &mut ItemStack) -> bool {
    menu.touch();
    super::inventory_add(
        &mut menu.state.containers[PLAYER],
        menu.state.selected,
        menu.state.creative,
        Some(env.loop_context),
        env.items,
        stack,
    )
}
