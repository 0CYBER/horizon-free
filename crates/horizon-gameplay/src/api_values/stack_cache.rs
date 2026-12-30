//! The API form of an engine item stack, kept for the next stack of the same content.
//!
//! A hit hands the stacks of the players to the mods that listen (an inventory read, an armour hook, a knockback
//! hook), and each hand-over encoded the whole component patch again (a map, a string per key, a compound, then the
//! API stack's own validation of it). A kit's stacks are the same for every player who carries it, so the answers repeat. The
//! conversion is a function of the stack (item, count, damage, components) and of the item's key in the loaded
//! registry, so an answer is reused only when all of that is the same (`horizon_client_lib::stack_memo`, and the key
//! looked up again). The API stack's component patch is shared copy-on-write, so handing out a copy costs a
//! reference count and a write by a mod never reaches the kept one.
use super::{ApiStack, EngineStack, StackReadError};
use horizon_client_lib::stack_memo::StackMemo;
use std::cell::RefCell;

thread_local! {
    static KEPT: RefCell<StackMemo<ApiStack>> = const { RefCell::new(StackMemo::new()) };
}

/// The conversion, from the start, with nothing kept: the reference the kept answers are compared with.
#[doc(hidden)]
pub fn convert_uncached(stack: &EngineStack) -> Result<ApiStack, StackReadError> {
    let key = mod_api::__private::item_key(&stack.item).ok_or(StackReadError::UnknownItem)?;
    let mut result = ApiStack::new(key, stack.count).ok_or(StackReadError::Empty)?;
    if stack.carries_component(None, "minecraft:damage") {
        result.set_damage(stack.damage);
    }
    // A mod sees a live stack, not ItemStack.CODEC's saved form. The pending map operation
    // travels in the existing component patch, including through a Wasm round trip.
    let mut patch = horizon_items::item_data::encode_extra_components(stack);
    if let Some(post) = stack.data().and_then(|d| d.map_post_processing) {
        use horizon_core::nbt::Tag;
        let Tag::Compound(patch) = patch.get_or_insert_with(|| Tag::Compound(Default::default()))
        else {
            unreachable!("component patches are compounds")
        };
        let operation = if post == 1 { "scale" } else { "lock" };
        patch.insert(
            "minecraft:map_post_processing".into(),
            Tag::String(operation.into()),
        );
    }
    if let Some(horizon_core::nbt::Tag::Compound(patch)) = patch {
        result
            .set_components(patch)
            .map_err(StackReadError::InvalidComponents)?;
    }
    Ok(result)
}

/// The API form of `stack`: the kept answer for a stack of the same content, else a new one (kept for the next).
pub(super) fn convert(stack: &EngineStack) -> Result<ApiStack, StackReadError> {
    let Some(key) = mod_api::__private::item_key(&stack.item) else {
        return convert_uncached(stack);
    };
    // A worn piece of armour is a new stack after every hit (its damage changed), so
    // the kept answer for the stack as it was never fitted. The API form depends on the damage in one place only: the
    // damage number set on it (`set_damage`, done when the stack carries a damage component, which a damage above 0
    // always does); the component patch is made without it. So the answer is kept for the stack at damage 0, and the
    // current damage is set on a copy of it: the hook sees the damage of the stack handed over. A stack that removes
    // the damage component (`!minecraft:damage`), or carries a damage of its own in the patch (`minecraft:damage`, which
    // `set_components` checks against the damage set before it), keeps its own answer: there the order of the two steps
    // shows.
    if stack.damage != 0
        && !stack.data().is_some_and(|data| {
            data.other("!minecraft:damage").is_some() || data.other("minecraft:damage").is_some()
        })
    {
        let mut unworn = stack.clone();
        unworn.damage = 0;
        let kept = KEPT.with(|kept| kept.borrow().get(&unworn, |api| api.item() == key));
        let base = match kept {
            Some(base) => base,
            None => match convert_uncached(&unworn) {
                Ok(base) => {
                    KEPT.with(|kept| kept.borrow_mut().put(&unworn, base.clone()));
                    base
                }
                Err(_) => return convert_uncached(stack),
            },
        };
        let mut api = base;
        api.set_damage(stack.damage);
        debug_assert_eq!(
            convert_uncached(stack),
            Ok(api.clone()),
            "the armor memo's answer differs from a conversion from the start"
        );
        return Ok(api);
    }
    if let Some(api) = KEPT.with(|kept| kept.borrow().get(stack, |api| api.item() == key)) {
        return Ok(api);
    }
    let api = convert_uncached(stack)?;
    KEPT.with(|kept| kept.borrow_mut().put(stack, api.clone()));
    Ok(api)
}
