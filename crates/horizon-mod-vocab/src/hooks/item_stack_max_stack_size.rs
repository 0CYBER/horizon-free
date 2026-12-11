//! The `item_stack_max_stack_size` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The maximum stack size for a specific item stack in a menu. Global client-side
    /// hook (`side = "client"`): it only affects client menus; server-side/LAN paths
    /// keep the vanilla limit unless the hook is extended to `both`.
    /// `stack` is the item stack being queried. `max_stack` arrives with
    /// the vanilla maximum (1-99). A listener may change `max_stack` to
    /// override the limit for this stack; the result is clamped to 1..=99.
    /// It is asked wherever menu stacks merge or fit, possibly many times per
    /// click, so answer fast. Unlike `can_fit_inside_container_items`, this is a
    /// global hook, not an item-part hook: every listener sees every queried stack.
    /// Diverges from upstream: new hook.
    #[hook(
        side = "client",
        contract = "listen",
        context = "loop",
        cancellable = false,
        target = "horizon_client_lib::menu::max_stack::native_item_stack_max_stack_size"
    )]
    fn item_stack_max_stack_size();
}
