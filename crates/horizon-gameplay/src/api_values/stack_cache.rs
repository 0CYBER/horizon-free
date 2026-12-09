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
    if let Some(horizon_core::nbt::Tag::Compound(patch)) =
        horizon_items::item_data::encode_extra_components(stack)
    {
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
    if let Some(api) = KEPT.with(|kept| kept.borrow().get(stack, |api| api.item() == key)) {
        return Ok(api);
    }
    let api = convert_uncached(stack)?;
    KEPT.with(|kept| kept.borrow_mut().put(stack, api.clone()));
    Ok(api)
}
