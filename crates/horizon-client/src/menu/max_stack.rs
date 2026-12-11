use horizon_world::native_load_context::LoopContext;

#[inline(never)]
pub fn native_item_stack_max_stack_size(
    context: &LoopContext,
    stack: &mod_api::ItemStack,
    max_stack: &mut u32,
) {
    mod_api::dispatch_item_stack_max_stack_size(
        &horizon_client_render::api_context::LoopReader(context).context(),
        stack,
        max_stack,
    );
}
