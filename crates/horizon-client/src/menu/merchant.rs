use super::*;

pub(super) fn merchant_update(menu: &mut Menu, env: &Env) {
    menu.touch();
    let Some(m) = menu.state.merchant.as_mut() else {
        return;
    };
    let (a, b) = (
        menu.state.containers[MAIN][0].as_ref(),
        menu.state.containers[MAIN][1].as_ref(),
    );
    let (a, b) = if a.is_none() { (b, None) } else { (a, b) };
    m.active = None;
    if a.is_none() || m.unheard {
        menu.state.containers[RESULT][0] = None;
        m.future_xp = 0;
        return;
    }
    if !m.offers.is_empty() {
        let (active, result) =
            crate::merchant::sell_item(&m.offers, env.items, a, b, Some(m.selection_hint));
        m.active = active;
        m.future_xp = if result.is_some() {
            active.map_or(0, |i| m.offers[i].xp)
        } else {
            0
        };
        menu.state.containers[RESULT][0] = result;
    }
    let has = menu.state.containers[RESULT][0].is_some();
    m.notify_trade_updated(has);
}

pub(super) fn merchant_check_take_achievements(menu: &mut Menu, stack: &ItemStack) {
    menu.touch();
    let n = std::mem::take(&mut menu.state.remove_count);
    menu.crafted_by(stack, n);
}

pub(super) fn merchant_take(menu: &mut Menu, env: &Env) {
    menu.touch();
    let Some(m) = menu.state.merchant.as_mut() else {
        return;
    };
    let Some(i) = m.active else { return };
    let Some(offer) = m.offers.get(i).cloned() else {
        return;
    };
    let (mut a, mut b) = (
        menu.state.containers[MAIN][0].take(),
        menu.state.containers[MAIN][1].take(),
    );
    let took = offer.take(env.items, &mut a, &mut b) || offer.take(env.items, &mut b, &mut a);
    // The payment stacks shrink in place, before the merchant hears of it.
    menu.state.containers[MAIN][0] = a;
    menu.state.containers[MAIN][1] = b;
    if took {
        let prices = m.notify_trade(i, env.trade, env.items);
        if prices {
            menu.merchant_update(env);
        }
        // setItem(0, buyA), setItem(1, buyB).
        menu.merchant_update(env);
        menu.merchant_update(env);
    }
}

pub(super) fn merchant_select(menu: &mut Menu, env: &Env, index: usize) {
    menu.touch();
    let Some(m) = menu.state.merchant.as_mut() else {
        return;
    };
    // MerchantContainer.setSelectionHint updates the result.
    m.selection_hint = index;
    let count = m.offers.len();
    menu.merchant_update(env);
    if index >= count {
        return;
    }
    for slot in [0usize, 1] {
        if let Some(mut old) = menu.state.containers[MAIN][slot].clone() {
            if !menu.move_to(env, &mut old, 3, 39, true) {
                return;
            }
            menu.state.containers[MAIN][slot] = (old.count > 0).then_some(old);
            menu.put(env, slot, menu.state.containers[MAIN][slot].clone());
        }
    }
    if menu.state.containers[MAIN][0].is_some() || menu.state.containers[MAIN][1].is_some() {
        return;
    }
    let Some(offer) = menu
        .merchant
        .as_ref()
        .and_then(|m| m.offers.get(index))
        .cloned()
    else {
        return;
    };
    menu.merchant_fill(env, 0, &offer.base_cost_a);
    if let Some(b) = &offer.cost_b {
        menu.merchant_fill(env, 1, b);
    }
}

pub(super) fn merchant_fill(
    menu: &mut Menu,
    env: &Env,
    payment: usize,
    cost: &crate::merchant::ItemCost,
) {
    menu.touch();
    for i in 3..39 {
        let Some(have) = menu.slot(i).cloned() else {
            continue;
        };
        if !cost.test(&have) {
            continue;
        }
        let current = menu.state.containers[MAIN][payment].clone();
        if current
            .as_ref()
            .is_some_and(|c| !c.same_item_same_components(&have))
        {
            continue;
        }
        let max = Menu::max_stack(env, &have);
        let current_count = current.as_ref().map_or(0, |c| c.count);
        let moved = max.saturating_sub(current_count).min(have.count);
        let payment_stack = ItemStack {
            count: current_count + moved,
            ..have.clone()
        };
        let slot = menu.state.slots[i];
        let mut left = have;
        left.count -= moved;
        menu.state.containers[slot.container][slot.index] = (left.count > 0).then_some(left);
        menu.put(env, payment, Some(payment_stack.clone()));
        if payment_stack.count >= max {
            break;
        }
    }
}

pub(super) fn merchant_close(menu: &mut Menu, env: &Env) {
    menu.touch();
    // AbstractContainerMenu.removed: the carried stack first.
    if let Some(mut carried) = menu.state.carried.take() {
        menu.place_back(env, &mut carried);
    }
    for slot in [0usize, 1] {
        if let Some(mut stack) = menu.state.containers[MAIN][slot].take() {
            menu.place_back(env, &mut stack);
        }
    }
}
