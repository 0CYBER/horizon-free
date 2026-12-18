//! The `placement_context` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Choose the source of this item's placement before checking whether the
    /// clicked block can be replaced. `context.pos` is still `context.hit_pos`
    /// and `replace_clicked` is provisional. Return `None` for the next Part
    /// or the original source. A directional source targets only the clicked
    /// block; a player source can place beside it. Neither grants permissions.
    /// Only finite player angles are accepted. Server previews can ask again
    /// before the actual placement, so answer without side effects.
    #[hook(
        side = "server",
        contract = "replace",
        out = "answer",
        scope = "item",
        key = "context",
        target = "horizon_client::game::native_hooks::base::GameLevel<'_>::native_placement_context",
        neoforge = "none (Horizon source selection before BlockPlaceContext resolution)"
    )]
    fn placement_context();
}
