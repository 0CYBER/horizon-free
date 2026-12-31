use super::*;

pub(super) fn button(menu: &mut Menu, env: &Env, id: i32) -> bool {
    menu.touch();
    if menu.state.kind == Kind::Lectern {
        return menu.lectern_button(env, id);
    }
    if menu.state.kind == Kind::Enchanting {
        return menu.enchant_click(id);
    }
    if menu.state.kind == Kind::Stonecutter {
        // StonecutterMenu.clickMenuButton: an invalid index is taken too.
        // A list made while a choice waits for the server's item tags
        // leaves that choice out, so its buttons aren't the server's
        // numbers: no click counts until the tags come and it lists again.
        if menu.state.data[0] == id || menu.state.stone.waiting {
            return false;
        }
        if id >= 0 && (id as usize) < menu.state.stone.recipes.len() {
            menu.state.data[0] = id;
            menu.stone_setup_result(env, id);
        }
        return true;
    }
    if menu.state.kind != Kind::Loom || id < 0 || id as usize >= menu.state.loom_patterns.len() {
        return false;
    }
    menu.state.data[0] = id;
    let pattern = menu.state.loom_patterns[id as usize].clone();
    menu.loom_setup_result(env, &pattern);
    true
}

pub(super) fn lectern_button(menu: &mut Menu, env: &Env, id: i32) -> bool {
    menu.touch();
    match id {
        100.. => menu.set_data(0, id - 100),
        1 => menu.set_data(0, menu.state.data[0] - 1),
        2 => menu.set_data(0, menu.state.data[0] + 1),
        3 if menu.state.may_build => {
            // removeItemNoUpdate: the whole book, and onBookItemRemove.
            let book = menu.state.containers[MAIN][0].take();
            menu.state.data[0] = 0;
            if let Some(mut book) = book
                && !menu.inventory_add(env, &mut book)
            {
                menu.drop_stack(&book);
            }
        }
        _ => return false,
    }
    true
}

pub(super) fn set_data(menu: &mut Menu, id: usize, value: i32) {
    menu.touch();
    if menu.state.kind == Kind::Lectern && id == 0 {
        // LecternBlockEntity.getPageInRange: Math.clamp(page, 0,
        // Math.max(pageCount - 1, 0)), so a book with no pages is page 0.
        let count = menu.state.containers[MAIN][0]
            .as_ref()
            .map_or(0, book_pages) as i32;
        menu.state.data[0] = value.max(0).min((count - 1).max(0));
        return;
    }
    menu.state.data[id] = value;
}

pub(super) fn hide_slot(menu: &mut Menu, slot: usize) {
    menu.touch();
    if let Kind::Mod(t) = menu.state.kind
        && slot < t.slots
    {
        menu.state.slots[slot].role = Role::Hidden;
    }
}

pub(super) fn set_slot_state(menu: &mut Menu, slot: usize, enabled: bool) {
    menu.touch();
    if menu.state.kind == Kind::CrafterBlock
        && slot < 9
        && menu.state.containers[MAIN][slot].is_none()
    {
        menu.state.data[slot] = i32::from(!enabled);
    }
}

pub(super) fn crafter_result(menu: &mut Menu, env: &Env) {
    menu.touch();
    menu.state.containers[RESULT][0] = env
        .recipes
        .find(env.loop_context, &menu.state.containers[MAIN], 3)
        .map(|(_, stack)| stack)
        .filter(|s| s.count > 0);
}

pub(super) fn loom_setup_result(menu: &mut Menu, env: &Env, pattern: &str) {
    menu.touch();
    let mut result = None;
    if let (Some(banner_stack), Some(dye)) = (
        menu.state.containers[MAIN][0].as_ref(),
        menu.state.containers[MAIN][1].as_ref(),
    ) && let Some(color) = env.banners.loom_dye(env.items, dye)
    {
        result = Some(banner::loom_result(banner_stack, &color, pattern));
    }
    menu.state.containers[RESULT][0] = result;
}

pub(super) fn loom_changed(menu: &mut Menu, env: &Env) {
    menu.touch();
    let has_inputs =
        menu.state.containers[MAIN][0].is_some() && menu.state.containers[MAIN][1].is_some();
    if !has_inputs {
        menu.state.containers[RESULT][0] = None;
        menu.state.loom_patterns.clear();
        menu.state.data[0] = -1;
        return;
    }
    let selected = menu.state.data[0];
    let valid = selected >= 0 && (selected as usize) < menu.state.loom_patterns.len();
    let pattern_item = menu.state.containers[MAIN][2].clone();
    let previous = std::mem::replace(
        &mut menu.state.loom_patterns,
        env.banners.selectable(pattern_item.as_ref()),
    );
    let shown = if menu.state.loom_patterns.len() == 1 {
        menu.state.data[0] = 0;
        Some(menu.state.loom_patterns[0].clone())
    } else if !valid {
        menu.state.data[0] = -1;
        None
    } else {
        let value = previous[selected as usize].clone();
        match menu.state.loom_patterns.iter().position(|p| *p == value) {
            Some(i) => {
                menu.state.data[0] = i as i32;
                Some(value)
            }
            None => {
                menu.state.data[0] = -1;
                None
            }
        }
    };
    match shown {
        Some(pattern) => {
            let full = menu.state.containers[MAIN][0]
                .as_ref()
                .is_some_and(banner::has_max_layers);
            if full {
                menu.state.data[0] = -1;
                menu.state.containers[RESULT][0] = None;
            } else {
                menu.loom_setup_result(env, &pattern);
            }
        }
        None => menu.state.containers[RESULT][0] = None,
    }
}

pub(super) fn stone_changed(menu: &mut Menu, env: &Env) {
    menu.touch();
    let input = menu.state.containers[MAIN][0]
        .as_ref()
        .map(|s| s.item.clone());
    if input == menu.state.stone.input {
        return;
    }
    menu.state.data[0] = -1;
    menu.state.containers[RESULT][0] = None;
    menu.state.stone = Stonecutter::listed(env, menu.state.containers[MAIN][0].as_ref());
}

pub(super) fn stone_setup_result(menu: &mut Menu, env: &Env, index: i32) {
    menu.touch();
    // SelectableRecipe.noRecipeCodec sends the client a display and
    // input test, not a recipe to assemble or award.
    let used = usize::try_from(index).ok().filter(|&i| {
        env.loop_context.side() == LoopSide::Server && i < menu.state.stone.recipes.len()
    });
    menu.state.stone.used = used;
    // The input's own test decides whether the recipe makes anything: a
    // list numbered by the packet's items may hold one it fails.
    let input = menu.state.containers[MAIN][0].as_ref();
    menu.state.containers[RESULT][0] = used
        .map(|i| &menu.state.stone.recipes[i])
        .filter(|r| input.is_some_and(|i| r.input.test_in(env.loop_context, i)))
        .map(|r| r.result.clone());
}

pub(super) fn stone_restore(menu: &mut Menu, env: &Env, selected: i32, state: Stonecutter) {
    if state.relists(env) {
        return;
    }
    menu.state.data[0] = selected;
    menu.state.stone = state;
}

pub(super) fn slot_changed(menu: &mut Menu, env: &Env, s: usize) {
    menu.touch();
    // MerchantContainer.setChanged: every slot of it, the result too.
    if menu.state.kind == Kind::Merchant && menu.state.slots[s].container != PLAYER {
        menu.merchant_update(env);
        return;
    }
    // SmithingMenu.slotsChanged runs for its result container too.
    if menu.state.kind == Kind::Smithing && menu.state.slots[s].container == RESULT {
        menu.smith_error(env);
        return;
    }
    // CartographyTableMenu: its result container calls slotsChanged too.
    if menu.state.kind == Kind::Cartography && menu.state.slots[s].container != PLAYER {
        menu.carto_changed(env);
        return;
    }
    if menu.state.slots[s].container != MAIN {
        return;
    }
    match menu.state.kind {
        Kind::Loom => menu.loom_changed(env),
        Kind::Stonecutter => menu.stone_changed(env),
        // GrindstoneMenu.createResult.
        Kind::Grindstone => {
            menu.state.containers[RESULT][0] = crate::stations::grindstone_result(
                env.loop_context,
                env.enchantments,
                env.items,
                menu.state.containers[MAIN][0].as_ref(),
                menu.state.containers[MAIN][1].as_ref(),
            );
        }
        Kind::CrafterBlock => menu.crafter_result(env),
        Kind::Anvil => menu.anvil_result(env),
        Kind::Enchanting => menu.enchant_changed(env),
        Kind::Smithing => {
            menu.smith_result(env);
            menu.smith_error(env);
        }
        _ => {}
    }
}

pub(super) fn inventory_slots_changed(menu: &mut Menu, env: &Env) {
    menu.touch();
    match menu.state.kind {
        Kind::Inventory | Kind::Crafting => menu.recompute(env),
        Kind::Loom => menu.loom_changed(env),
        Kind::Stonecutter => menu.stone_changed(env),
        Kind::Cartography => menu.carto_changed(env),
        Kind::Merchant => menu.merchant_update(env),
        // ItemCombinerMenu.slotsChanged only for its inputs; the
        // smithing table's hasRecipeError always.
        Kind::Smithing => menu.smith_error(env),
        _ => {}
    }
}

pub(super) fn enchant_click(menu: &mut Menu, id: i32) -> bool {
    menu.touch();
    let Some(i) = usize::try_from(id).ok().filter(|&i| i < 3) else {
        return false;
    };
    let need = id + 1;
    let lapis = menu.state.containers[MAIN][1]
        .as_ref()
        .map_or(0, |l| l.count as i32);
    if lapis < need && !menu.state.creative {
        return false;
    }
    if menu.state.data[i] <= 0
        || menu.state.containers[MAIN][0].is_none()
        || (menu.state.levels < need || menu.state.levels < menu.state.data[i])
            && !menu.state.creative
    {
        return false;
    }
    menu.state.enchant_button = Some(i);
    true
}

pub(super) fn enchant_changed(menu: &mut Menu, env: &Env) {
    menu.touch();
    let enchantable = menu.state.containers[MAIN][0]
        .as_ref()
        .is_some_and(|s| crate::stations::is_enchantable(env.enchantments, s));
    if enchantable {
        menu.state.enchant_changed = true;
    } else {
        menu.state.data[..3].fill(0);
        menu.state.data[4..].fill(-1);
    }
}

pub(super) fn anvil_result(menu: &mut Menu, env: &Env) {
    menu.touch();
    let hover = menu.state.containers[MAIN][0]
        .as_ref()
        .map(|i| env.hover_name(i))
        .unwrap_or_default();
    let out = crate::stations::anvil_result(
        env.enchantments,
        env.items,
        menu.state.containers[MAIN][0].as_ref(),
        menu.state.containers[MAIN][1].as_ref(),
        menu.state.anvil.name.as_deref(),
        &hover,
        menu.state.creative,
    );
    // onlyRenaming is reset, repairItemCountCost only where an input is.
    menu.state.anvil.only_renaming = out.only_renaming;
    if menu.state.containers[MAIN][0].is_some() {
        menu.state.anvil.repair_count = out.repair_item_count_cost;
    }
    menu.state.data[0] = out.cost;
    menu.state.containers[RESULT][0] = out.result;
    menu.state.anvil_made = true;
}

pub(super) fn anvil_state(menu: &Menu) -> crate::stations::AnvilResult {
    crate::stations::AnvilResult {
        result: menu.state.containers[RESULT][0].clone(),
        cost: menu.state.data[0],
        repair_item_count_cost: menu.state.anvil.repair_count,
        only_renaming: menu.state.anvil.only_renaming,
    }
}

pub(super) fn anvil_update(menu: &Menu) -> Option<AnvilUpdate> {
    let left = menu.state.containers[MAIN][0].clone()?;
    let right = menu.state.containers[MAIN][1].clone();
    Some(AnvilUpdate::new(
        left,
        right,
        menu.state.anvil.name.clone(),
        &menu.anvil_state(),
    ))
}

pub(super) fn anvil_updated(menu: &mut Menu, update: AnvilUpdate, cancel: bool) {
    menu.touch();
    let mut state = menu.anvil_state();
    update.answer(cancel, &mut state);
    menu.state.anvil.only_renaming = state.only_renaming;
    menu.state.anvil.repair_count = state.repair_item_count_cost;
    menu.state.data[0] = state.cost;
    menu.state.containers[RESULT][0] = state.result;
}

pub(super) fn grindstone_place(menu: &Menu) -> GrindstonePlace {
    GrindstonePlace {
        top: menu.state.containers[MAIN][0].clone(),
        bottom: menu.state.containers[MAIN][1].clone(),
        vanilla_output: menu.state.containers[RESULT][0].clone(),
        output: None,
        xp: -1,
    }
}

pub(super) fn grindstone_placed(menu: &mut Menu, place: GrindstonePlace, cancel: bool) {
    menu.touch();
    menu.state.grind_xp = -1;
    if cancel {
        menu.state.containers[RESULT][0] = None;
    } else if let Some(output) = place.output {
        menu.state.grind_xp = place.xp.max(-1);
        menu.state.containers[RESULT][0] = Some(output);
    }
}

pub(super) fn grindstone_taken(
    menu: &mut Menu,
    env: &Env,
    take: GrindstoneTake,
    cancel: bool,
) -> Option<i32> {
    menu.touch();
    if cancel {
        return None;
    }
    if take.xp < 0 {
        menu.state.ground = Some(crate::stations::grindstone_xp_base(
            env.enchantments,
            take.top.as_ref(),
            take.bottom.as_ref(),
        ));
    }
    menu.put(env, 0, take.new_top);
    menu.put(env, 1, take.new_bottom);
    (take.xp >= 0).then_some(take.xp)
}

pub(super) fn beacon_update(
    menu: &mut Menu,
    env: &Env,
    primary: Option<(i32, &str)>,
    secondary: Option<(i32, &str)>,
) -> bool {
    menu.touch();
    if menu.state.kind != Kind::Beacon || menu.state.containers[MAIN][0].is_none() {
        return false;
    }
    let levels = menu.state.data[0];
    let (p, s) = (
        beacon_required_levels(primary.map(|e| e.1)),
        beacon_required_levels(secondary.map(|e| e.1)),
    );
    let valid = !(secondary.is_some() && levels < 4)
        && p <= levels
        && s <= levels
        && p < 4
        && !(s != 0 && s < 4 && primary.map(|e| e.0) != secondary.map(|e| e.0));
    if !valid {
        return false;
    }
    menu.state.data[1] = primary.map_or(0, |e| e.0 + 1);
    menu.state.data[2] = secondary.map_or(0, |e| e.0 + 1);
    menu.remove(env, 0, 1);
    true
}

pub(super) fn rename(menu: &mut Menu, env: &Env, name: &str) -> bool {
    menu.touch();
    // StringUtil.filterText, then validateName's length limit.
    let name: String = name
        .chars()
        .filter(|&c| c != '\u{a7}' && c >= ' ' && c != '\u{7f}')
        .collect();
    if menu.state.kind != Kind::Anvil
        || name.encode_utf16().count() > 50
        || menu.state.anvil.name.as_deref() == Some(&name)
    {
        return false;
    }
    if let Some(result) = menu.state.containers[RESULT][0].as_mut() {
        result.data_mut().custom_name = (!horizon_core::java_character::is_blank(&name))
            .then(|| horizon_core::nbt::Tag::String(name.as_str().into()));
        result.tidy();
    }
    menu.state.anvil.name = Some(name);
    menu.anvil_result(env);
    true
}

pub(super) fn smith_result(menu: &mut Menu, env: &Env) {
    menu.touch();
    if env.loop_context.side() == LoopSide::Client {
        menu.state.containers[RESULT][0] = None;
        return;
    }
    let [a, b, c] = [0, 1, 2].map(|i| menu.state.containers[MAIN][i].as_ref());
    menu.state.containers[RESULT][0] =
        env.station_recipes
            .smithing_result(env.loop_context, env.enchantments, a, b, c);
}

pub(super) fn smith_error(menu: &mut Menu, env: &Env) {
    if env.loop_context.side() == LoopSide::Client {
        return;
    }
    menu.touch();
    let error = menu.state.containers[MAIN].iter().all(Option::is_some)
        && menu.state.containers[RESULT][0].is_none();
    menu.state.data[0] = i32::from(error);
}

pub(super) fn carto_changed(menu: &mut Menu, env: &Env) {
    menu.touch();
    let [map, extra] = [0, 1].map(|i| menu.state.containers[MAIN][i].clone());
    if menu.state.containers[RESULT][0].is_some() && (map.is_none() || extra.is_none()) {
        menu.state.containers[RESULT][0] = None;
        return;
    }
    let (Some(map), Some(extra), Some(maps)) = (map, extra, env.maps) else {
        return;
    };
    let Some((locked, scale)) = map
        .data()
        .and_then(|d| d.map_id)
        .and_then(|id| maps.state(id))
    else {
        return;
    };
    let extendable = env
        .items
        .item_tags
        .get("minecraft:extendable_maps")
        .is_some_and(|t| t.contains(&*map.item));
    let copy = |count: u32, post: Option<u8>| {
        let mut out = ItemStack {
            count,
            ..map.clone()
        };
        if post.is_some() {
            out.data_mut().map_post_processing = post;
        }
        out
    };
    menu.state.containers[RESULT][0] = match &*extra.item {
        "minecraft:paper" if extendable && !locked && scale < 4 => Some(copy(1, Some(1))),
        "minecraft:glass_pane" if !locked => Some(copy(1, Some(0))),
        "minecraft:map" => Some(copy(2, None)),
        _ => None,
    };
}

pub(super) fn map_crafted(maps: Option<&dyn Maps>, stack: &mut ItemStack) -> bool {
    if stack.count == 0 || &*stack.item != "minecraft:filled_map" {
        return false;
    }
    let Some(data) = stack.data() else {
        return false;
    };
    let (Some(maps), Some(id), Some(post)) = (maps, data.map_id, data.map_post_processing) else {
        return false;
    };
    let Some(new) = maps.derive(id, post == 1) else {
        return false;
    };
    let data = stack.data_mut();
    data.map_post_processing = None;
    data.map_id = Some(new);
    true
}

pub(super) fn anvil_undo(menu: &Menu) -> AnvilUndo {
    AnvilUndo {
        inputs: menu.state.containers[MAIN].clone(),
        result: menu.state.containers[RESULT][0].clone(),
        cost: menu.state.data[0],
        player: menu.state.containers[PLAYER].clone(),
        carried: menu.state.carried.clone(),
    }
}

pub(super) fn anvil_cancel(menu: &mut Menu, undo: AnvilUndo) {
    menu.touch();
    menu.state.containers[MAIN] = undo.inputs;
    menu.state.containers[RESULT][0] = undo.result;
    menu.state.data[0] = undo.cost;
    menu.state.containers[PLAYER] = undo.player;
    menu.state.carried = undo.carried;
    menu.state.anvil_craft = None;
    menu.state.dropped.clear();
}

pub(super) fn anvil_take(menu: &mut Menu, env: &Env) {
    menu.touch();
    let cost = menu.state.data[0];
    if !menu.state.creative {
        // Player.giveExperienceLevels(-cost).
        menu.state.level_change -= cost;
        menu.state.drops.push(format!(
            "levels{}{}",
            if cost <= 0 { "+" } else { "" },
            -cost
        ));
    }
    let repair = menu.state.anvil.repair_count;
    if repair > 0 {
        let addition = menu.state.containers[MAIN][1]
            .clone()
            .filter(|a| a.count > repair)
            .map(|mut a| {
                a.count -= repair;
                a
            });
        menu.put(env, 1, addition);
    } else if !menu.state.anvil.only_renaming {
        menu.put(env, 1, None);
    }
    menu.state.data[0] = 0;
    menu.put(env, 0, None);
    menu.state.combined = true;
}

pub(super) fn result_recipe<'r>(menu: &Menu, env: &Env<'r>) -> Option<(&'r str, ItemStack)> {
    env.recipes.find_hinted(
        env.loop_context,
        crate::crafting::Crafter::player(env.player),
        &menu.state.containers[GRID],
        menu.state.grid_size,
        menu.state.recipe_used.as_deref(),
        &|id| {
            env.maps
                .and_then(|maps| maps.state(id))
                .map(|(_, scale)| scale)
        },
    )
}

pub(super) fn furnace_take(menu: &mut Menu, env: &Env, carried: &ItemStack) {
    menu.touch();
    let removed = std::mem::take(&mut menu.state.output_removed);
    menu.crafted_by(carried, removed as i32);
    if menu.state.item_smelted_hook && env.loop_context.side() == LoopSide::Server {
        let carried = (carried.count > 0).then(|| carried.clone());
        menu.state.item_smelted.push((carried, removed));
    }
}
