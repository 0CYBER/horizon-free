use super::*;

pub(super) fn kind_parse(name: &str) -> Option<Kind> {
    if let Some(rows) = name.strip_prefix("chest") {
        return rows.parse().ok().map(Kind::Chest);
    }
    if let Some(columns) = name.strip_prefix("mount") {
        return columns.parse().ok().map(Kind::Mount);
    }
    Some(match name {
        "inventory" => Kind::Inventory,
        "crafting" => Kind::Crafting,
        "hopper" => Kind::Hopper,
        "dispenser" => Kind::Dispenser,
        "shulker" => Kind::Shulker,
        "furnace" => Kind::Furnace("smelting"),
        "blast_furnace" => Kind::Furnace("blasting"),
        "smoker" => Kind::Furnace("smoking"),
        "brewing" => Kind::Brewing,
        "crafter" => Kind::Crafter,
        "crafter_be" => Kind::CrafterBlock,
        "loom" => Kind::Loom,
        "stonecutter" => Kind::Stonecutter,
        "grindstone" => Kind::Grindstone,
        "anvil" => Kind::Anvil,
        "smithing" => Kind::Smithing,
        "enchanting" => Kind::Enchanting,
        "beacon" => Kind::Beacon,
        "cartography" => Kind::Cartography,
        "lectern" => Kind::Lectern,
        "merchant" => Kind::Merchant,
        "item_picker" => Kind::ItemPicker,
        _ => return None,
    })
}

pub(super) fn slot_view_with_staged(
    view: &mut MenuSlotView<'_, '_>,
    edit: &mut dyn FnMut(&mut dyn SlotView) -> bool,
) -> bool {
    let mut menu = view.menu.clone();
    if let Some(session) = &mut menu.merchant {
        for sequence in session.sequences.values_mut() {
            sequence.stage();
        }
    }
    let mut run = |maps: Option<&dyn Maps>, maker: Option<&dyn crate::merchant::MapMaker>| {
        let trade = view.env.trade.map(|trade| crate::merchant::TradeEnv {
            maps: maker,
            ..*trade
        });
        let env = Env {
            maps,
            trade: trade.as_ref(),
            ..*view.env
        };
        edit(&mut MenuSlotView {
            menu: &mut menu,
            env: &env,
            slot: view.slot,
        }) && menu.merchant.as_mut().is_none_or(|session| {
            crate::random_sequences::Sequence::commit_staged(&mut session.sequences)
        })
    };
    let mut with_maps = |maker: Option<&dyn crate::merchant::MapMaker>| match view.env.maps {
        Some(maps) => maps.with_staged(&mut |maps| run(Some(maps), maker)),
        None => run(None, maker),
    };
    let accepted = match view.env.trade.and_then(|trade| trade.maps) {
        Some(maker) => maker.with_staged(&mut |maker| with_maps(Some(maker))),
        None => with_maps(None),
    };
    if accepted {
        view.menu.install_state(menu);
    }
    accepted
}

pub(super) fn stonecutter_listed(env: &Env, input: Option<&ItemStack>) -> Stonecutter {
    let recipes = match input {
        Some(stack) => env
            .stonecutting()
            .iter()
            .filter(|r| r.input.test_in(env.loop_context, stack))
            .map(|r| {
                // A remote player's list on this server numbers by what
                // the packet sent; the recipe itself (its full input
                // test and result) is this game's.
                env.stonecutting
                    .filter(|_| !r.id.is_empty())
                    .and_then(|_| {
                        env.station_recipes
                            .stonecutting
                            .iter()
                            .find(|own| own.id == r.id)
                    })
                    .unwrap_or(r)
                    .clone()
            })
            .collect(),
        None => Arc::from([]),
    };
    Stonecutter {
        recipes,
        input: input.map(|s| s.item.clone()),
        used: None,
        from_server: env.stonecutting.is_some(),
        waiting: env.stonecutting.is_some_and(|t| waits(t)),
    }
}

pub(super) fn stack_limit_impl(
    context: Option<&LoopContext>,
    info: Option<&crate::items::ItemInfo>,
    stack: &ItemStack,
) -> u32 {
    let patched = stack.data().and_then(|d| {
        if d.other("!minecraft:max_stack_size").is_some() {
            return Some(1);
        }
        match d.other("minecraft:max_stack_size") {
            Some(horizon_core::nbt::Tag::Int(n)) if (1..=99).contains(n) => Some(*n as u32),
            _ => None,
        }
    });
    let mut max = patched.unwrap_or_else(|| info.map_or(64, |i| i.max_stack));
    if let Some(context) = context {
        crate::native_client_hooks::max_stack_size(context, stack, &mut max);
        max = max.clamp(1, 99);
    }
    max
}

pub(super) fn inventory_add_impl(
    inventory: &mut [Option<ItemStack>],
    selected: usize,
    creative: bool,
    context: Option<&LoopContext>,
    items: &Items,
    stack: &mut ItemStack,
) -> bool {
    if stack.count == 0 || &*stack.item == "minecraft:air" {
        return false;
    }
    if crate::stations::is_damaged(items, stack) {
        if let Some(slot) = inventory[..36].iter().position(Option::is_none) {
            inventory[slot] = Some(stack.clone());
            stack.count = 0;
            return true;
        }
        if creative {
            stack.count = 0;
            return true;
        }
        return false;
    }
    loop {
        let last = stack.count;
        let slot = slot_with_space(inventory, selected, context, items, stack)
            .or_else(|| inventory[..36].iter().position(Option::is_none));
        if let Some(slot) = slot {
            let cell = inventory[slot].get_or_insert_with(|| {
                let mut empty = stack.clone();
                empty.count = 0;
                empty
            });
            let add = stack.count.min(
                item_max_stack(context, items, if cell.count == 0 { stack } else { cell })
                    .saturating_sub(cell.count),
            );
            cell.count += add;
            stack.count -= add;
        }
        if stack.count == 0 || stack.count >= last {
            if stack.count == last && creative {
                stack.count = 0;
                return true;
            }
            return stack.count < last;
        }
    }
}
